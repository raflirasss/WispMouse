// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/thermaltake/index.ts, src/drivers/thermaltake/hid.ts
// (test vectors from src/thermaltake/index.test.ts, src/drivers/thermaltake/hid.test.ts; notes in
// docs/thermaltake-iris-testing.md; channel choice from src/drivers/registry.ts THERMALTAKE_CHANNEL_SCORE).
//! Tt eSPORTS (Thermaltake) Iris Optical RGB, VID 264A PID 1019, and its Hatsune Miku Edition (same ids and name).
//!
//! The settings live in five onboard profiles of 2048 bytes each. Every change reads the active profile whole,
//! patches only the bytes it owns (polling, angle snapping, debounce, DPI stages), writes the block back inside a
//! flash write window and reads it again: the read-back must match byte for byte, else the old block goes back.
//!
//! Two command paths, picked like OpenMouse's registry (`THERMALTAKE_CHANNEL_SCORE`: config 7, short 5, none 2):
//! - `Channel::Config`: interface 1 col03, usage page 0x08 (LED) usage 0x4B, 2052-byte feature reports. Report 0x0C
//!   carries the commands, report 0x05 a whole profile. Everything works here.
//! - `Channel::Short`: interface 0, the Generic Desktop Mouse collection with its unnumbered 8-byte vendor feature
//!   report. The same command parser answers there, truncated to 8 bytes: firmware, the active profile and profile
//!   switching only (a profile block does not fit).
//! - `Channel::None`: neither is there. Shown as connected; nothing is sent.
//!
//! Never sent: lighting (`C4 16` live colour, profile bytes 160..1898), buttons and macros (`C4 0B`, report 0x04),
//! report 0x06, firmware update, any register but 0x0D, and no profile byte outside the five settings above.
//! Details and sources: docs/thermaltake-protocol.md.

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Onboard, CONFIG_DIR, OTHER_PROFILE, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x264A;
pub const PID_IRIS: u16 = 0x1019;
/// (PID, name). The Miku Edition enumerates with the same id and product string.
const MODELS: &[(u16, &str)] = &[(PID_IRIS, "Tt eSPORTS Iris Optical RGB")];

const CONFIG_PAGE: u16 = 0x0008;
const CONFIG_USAGE: u16 = 0x004B;
/// Report id + 2052 bytes, as `HidP_GetCaps` gives it for col03.
const CONFIG_FEATURE_LEN: u16 = 2053;
const SHORT_PAGE: u16 = 0x0001;
const SHORT_USAGE: u16 = 0x0002;
/// Report id 0 + 8 bytes (interface 0's vendor feature, page 0xFF00 usage 0x80, inside the mouse collection).
const SHORT_FEATURE_LEN: u16 = 9;

/// Bytes after the report id of every feature report on the config collection.
pub const REPORT_LEN: usize = 2052;
pub const SHORT_LEN: usize = 8;
const R_CMD: u8 = 0x0C;
const R_PROFILE: u8 = 0x05;
const R_SHORT: u8 = 0x00;
/// Status byte in front of a good reply (where the report id would be).
const STATUS_OK: u8 = 0xB0;

pub const PROFILES: u8 = 5;
pub const PROFILE_LEN: usize = 2048;
const REG_PROFILE: u8 = 0x0D;

// offsets into the 2048 profile bytes
const O_RATE: usize = 0;
const O_SNAP: usize = 2;
const O_DEBOUNCE: usize = 4;
const O_LEVELS: usize = 8;
const O_DPI: usize = 9;
/// The only profile bytes this driver changes.
const OWNED: [usize; 8] = [O_RATE, O_SNAP, O_DEBOUNCE, O_LEVELS, O_DPI, O_DPI + 1, O_DPI + 2, O_DPI + 3];

const DPI_MIN: u16 = 100;
const DPI_MAX: u16 = 5000;
const DPI_STEP: u16 = 100;
const MAX_STAGES: u8 = 4;
const DEB_MIN: u8 = 8;
const DEB_MAX: u8 = 32;
/// Debounce stored outside 8..32 ms: not known, written as it is.
pub const DEB_KEEP: u8 = 255;
const SNAP_ON: u8 = 0x80;

/// (code, Hz) in the vendor slider's order. 1500 Hz (0x10) is left out: the vendor tool writes it but reads it back as
/// 1000 Hz (docs/thermaltake-iris-testing.md, "Not verified").
const RATES: [(u8, u16); 5] = [(0x08, 125), (0x04, 250), (0x02, 500), (0x01, 1000), (0x00, 2000)];
const RATES_HZ: [u16; 5] = [125, 250, 500, 1000, 2000];
const DEBOUNCE_MS: [u8; 25] = {
    let mut d = [0u8; 25];
    let mut i = 0;
    while i < 25 {
        d[i] = DEB_MIN + i as u8;
        i += 1;
    }
    d
};

// waits the vendor tool leaves after each step; the flash write is the slow one
const W_FIRMWARE: u64 = 100;
const W_REGISTER: u64 = 20;
const W_PROFILE_READ: u64 = 150;
const W_BEGIN: u64 = 100;
const W_FLASH: u64 = 400;
const W_END: u64 = 20;
const W_SWITCH: u64 = 300;

const REFRESH_EVERY: Duration = Duration::from_secs(30);
const MODE_CABLE: &str = "Kabel USB";

const EXTRAS: &[Extra] = &[Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE }];

const MODEL_NAMES: &[&str] = &["Tt eSPORTS Iris Optical RGB", "Tt eSPORTS Iris Optical RGB Hatsune Miku Edition"];

/// Config collection: DPI stages, polling, debounce, angle snapping, five profiles.
const IRIS: Caps = Caps {
    id: "thermaltake-iris",
    name: "Tt eSPORTS Iris Optical RGB",
    models: MODEL_NAMES,
    verified: false,
    settings: true,
    dpi_min: DPI_MIN,
    dpi_max: DPI_MAX,
    dpi_step: DPI_STEP,
    rates_hz: &RATES_HZ,
    debounce_max: DEB_MAX,
    debounce_opts: &DEBOUNCE_MS,
    dpi_ranges: &[],
    max_stages: MAX_STAGES,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: false,
    extras: EXTRAS,
    reset: false,
    onboard: Onboard { stages_editable: true, profiles: PROFILES, ..super::NO_ONBOARD },
    official_app: Some("Iris"),
    official_msg: "App resmi mouse sedang terbuka",
    // the Iris app talks to the same collection and rewrites the active profile when it starts
    official_exe: Some("IrisMain.exe"),
    usb_ids: &[(VID, PID_IRIS)],
};
pub static CAPS: Caps = IRIS;

/// Only the 8-byte report: profile switching, no settings.
const SHORT: Caps = Caps {
    settings: false,
    rates_hz: &[],
    debounce_max: 0,
    debounce_opts: &[],
    max_stages: 1,
    extras: &[],
    onboard: Onboard { profiles: PROFILES, ..super::NO_ONBOARD },
    ..IRIS
};
pub static CAPS_SHORT: Caps = SHORT;

/// Neither command path: detected only, nothing is sent.
pub static CAPS_DETECT: Caps = Caps { onboard: Onboard { ..super::NO_ONBOARD }, ..SHORT };

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Channel {
    Config,
    Short,
    None,
}

// ---------- frames ----------

/// A command: its 8 meaningful bytes (the config report pads them to 2052 with zeros).
pub type Cmd = [u8; SHORT_LEN];

pub const fn read_firmware() -> Cmd {
    [0xC4, 0x08, 0, 0, 0, 0, 0, 0]
}
/// Select profile `p` (0-based); the next report 0x05 read returns it.
pub const fn read_profile(p: u8) -> Cmd {
    [0xC4, 0x0C, p, 0, 0, 0, 0, 0]
}
pub const fn begin_write() -> Cmd {
    [0xC4, 0x10, 0, 0, 0, 0, 0, 0]
}
pub const fn end_write() -> Cmd {
    [0xC4, 0x00, 0, 0, 0, 0, 0, 0]
}
pub const fn read_active() -> Cmd {
    [0xDF, REG_PROFILE, 0, 0, 0, 0, 0, 0]
}
/// The profile register holds the profile count (5) in its high nibble.
pub const fn write_active(p: u8) -> Cmd {
    [0xDE, REG_PROFILE, 0, 0, (PROFILES << 4) + p, 0, 0, 0]
}

/// The payload a command goes out with on `ch`.
pub fn payload(ch: Channel, c: &Cmd) -> Vec<u8> {
    let mut p = c.to_vec();
    if ch == Channel::Config {
        p.resize(REPORT_LEN, 0);
    }
    p
}

/// Two's complement of the byte sum: block + checksum sums to zero modulo 256.
pub fn checksum(data: &[u8]) -> u8 {
    data.iter().fold(0u8, |s, b| s.wrapping_add(*b)).wrapping_neg()
}

/// Report 0x05 payload for a whole profile: `[0, profile, checksum, data[2048], 0]`.
pub fn profile_write(p: u8, data: &[u8]) -> Vec<u8> {
    let mut out = vec![0u8; REPORT_LEN];
    out[1] = p;
    out[2] = checksum(data);
    out[3..3 + PROFILE_LEN].copy_from_slice(&data[..PROFILE_LEN]);
    out
}

/// One of the frames this driver may send, checked right before every send. `base`: the block last read from the
/// profile a 0x05 write goes to; only the settings bytes may differ from it, and only to values the mouse takes.
pub fn allowed(ch: Channel, report: u8, p: &[u8], base: Option<(u8, &[u8])>) -> bool {
    match (ch, report) {
        (Channel::Config, R_CMD) if p.len() == REPORT_LEN => p[SHORT_LEN..].iter().all(|b| *b == 0) && command_ok(ch, &p[..SHORT_LEN]),
        (Channel::Short, R_SHORT) if p.len() == SHORT_LEN => command_ok(ch, p),
        (Channel::Config, R_PROFILE) if p.len() == REPORT_LEN => {
            let (prof, data) = (p[1], &p[3..3 + PROFILE_LEN]);
            let Some((bp, b)) = base else { return false };
            p[0] == 0
                && p[REPORT_LEN - 1] == 0
                && prof < PROFILES
                && bp == prof
                && b.len() == PROFILE_LEN
                && p[2] == checksum(data)
                && (0..PROFILE_LEN).all(|i| data[i] == b[i] || (OWNED.contains(&i) && byte_ok(i, data)))
        }
        _ => false,
    }
}

fn command_ok(ch: Channel, c: &[u8]) -> bool {
    let config = ch == Channel::Config;
    match c {
        [0xC4, 0x08, 0, 0, 0, 0, 0, 0] | [0xDF, REG_PROFILE, 0, 0, 0, 0, 0, 0] | [0xC4, 0x00, 0, 0, 0, 0, 0, 0] => true,
        [0xDE, REG_PROFILE, 0, 0, v, 0, 0, 0] => v >> 4 == PROFILES && v & 0x0F < PROFILES,
        // profile blocks travel only on the config collection
        [0xC4, 0x0C, p, 0, 0, 0, 0, 0] => config && *p < PROFILES,
        [0xC4, 0x10, 0, 0, 0, 0, 0, 0] => config,
        _ => false,
    }
}

/// A changed settings byte holds a value the vendor tool writes there.
fn byte_ok(i: usize, d: &[u8]) -> bool {
    let count = d[O_LEVELS] >> 4;
    match i {
        O_RATE => RATES.iter().any(|(c, _)| *c == d[i]),
        O_SNAP => d[i] == SNAP_ON || d[i] == 0,
        O_DEBOUNCE => (DEB_MIN - 7..=DEB_MAX - 7).contains(&d[i]),
        O_LEVELS => (1..=MAX_STAGES).contains(&count) && d[i] & 0x0F < count,
        _ => (1..=(DPI_MAX / DPI_STEP) as u8).contains(&d[i]),
    }
}

// ---------- replies ----------

/// A command reply with its status slot at index 0: the config report puts 0xB0 over the report id, the short report
/// keeps its id 0 in front. None when it is not a good reply.
pub fn command_frame(ch: Channel, raw: &[u8]) -> Option<Vec<u8>> {
    let mut f = match ch {
        Channel::Config => raw.to_vec(),
        Channel::Short if raw.len() == SHORT_LEN + 1 => raw[1..].to_vec(),
        Channel::Short if raw.len() == SHORT_LEN => raw.to_vec(),
        _ => return None,
    };
    if f.is_empty() || f[0] != STATUS_OK {
        return None;
    }
    f.resize(f.len().max(SHORT_LEN), 0);
    Some(f)
}

/// Firmware byte of a `C4 08` reply (`B0 55 AA <version>`).
pub fn parse_firmware(ch: Channel, raw: &[u8]) -> Option<u8> {
    let f = command_frame(ch, raw)?;
    (raw.len() >= 4 && f[1] == 0x55 && f[2] == 0xAA).then_some(f[3])
}

/// 0-based active profile of a `DF 0D` reply (`B0 C0 0D 00 00 5p`).
pub fn parse_active(ch: Channel, raw: &[u8]) -> Option<u8> {
    let f = command_frame(ch, raw)?;
    let (count, active) = (f[5] >> 4, f[5] & 0x0F);
    (f[2] == REG_PROFILE && count == PROFILES && active < count).then_some(active)
}

/// The 2048 bytes of a report 0x05 reply `[05, B0, profile, checksum, data..]`, or None when the status, profile or
/// checksum is wrong or the reply is short.
pub fn parse_profile(raw: &[u8], p: u8) -> Option<Vec<u8>> {
    if raw.len() < 4 + PROFILE_LEN || raw[1] != STATUS_OK || raw[2] != p {
        return None;
    }
    let data = &raw[4..4 + PROFILE_LEN];
    (checksum(data) == raw[3]).then(|| data.to_vec())
}

// ---------- settings <-> profile ----------

/// Stage count of the level byte; the vendor tool reads anything outside 1..4 as 4.
fn stage_count(levels: u8) -> u8 {
    let n = levels >> 4;
    if (1..=MAX_STAGES).contains(&n) { n } else { MAX_STAGES }
}

fn rate_idx(code: u8) -> u8 {
    RATES.iter().position(|(c, _)| *c == code).map_or(0, |i| i as u8 + 1)
}

/// Settings stored in profile `d`. Polling outside the list: rate_idx 0; debounce outside 8..32 ms: DEB_KEEP.
pub fn settings_of(d: &[u8]) -> Settings {
    let count = stage_count(d[O_LEVELS]);
    let mut dpi = [0u16; STAGES];
    for (i, v) in dpi.iter_mut().enumerate().take(count as usize) {
        *v = d[O_DPI + i] as u16 * DPI_STEP;
    }
    let deb = d[O_DEBOUNCE];
    Settings {
        rate_idx: rate_idx(d[O_RATE]),
        dpi_count: count,
        active_stage: (d[O_LEVELS] & 0x0F).min(count - 1) + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: if (1..=25).contains(&deb) { deb + 7 } else { DEB_KEEP },
        extras: [("angle_snap".to_string(), (d[O_SNAP] & SNAP_ON != 0) as u16)].into(),
    }
}

/// Stages taken into use without a DPI (0) get the value stored in that slot, or 100 when it holds none.
fn fill_stages(d: &[u8], cur: &Settings, new: &mut Settings) {
    for i in cur.dpi_count as usize..(new.dpi_count as usize).min(MAX_STAGES as usize) {
        if new.dpi[i] == 0 {
            let v = d[O_DPI + i] as u16 * DPI_STEP;
            new.dpi[i] = if (DPI_MIN..=DPI_MAX).contains(&v) { v } else { DPI_MIN };
        }
    }
}

fn stages_differ(cur: &Settings, new: &Settings) -> bool {
    let n = new.dpi_count as usize;
    new.dpi_count != cur.dpi_count || new.active_stage != cur.active_stage || new.dpi[..n] != cur.dpi[..n]
}

/// Profile `d` with the fields where `new` differs from `cur` (= `settings_of(d)`); every other byte as it was.
/// `new` passed `check_settings`.
pub fn plan(d: &[u8], cur: &Settings, new: &Settings) -> Vec<u8> {
    let mut out = d.to_vec();
    if new.rate_idx != cur.rate_idx && new.rate_idx != 0 {
        out[O_RATE] = RATES[new.rate_idx as usize - 1].0;
    }
    // the level byte stays as stored unless the stages change (a polling change never rewrites it)
    if stages_differ(cur, new) {
        for i in 0..new.dpi_count as usize {
            if i >= cur.dpi_count as usize || new.dpi[i] != cur.dpi[i] {
                out[O_DPI + i] = (new.dpi[i] / DPI_STEP) as u8;
            }
        }
        out[O_LEVELS] = (new.dpi_count << 4) | (new.active_stage - 1);
    }
    if new.debounce_ms != cur.debounce_ms && new.debounce_ms != DEB_KEEP {
        out[O_DEBOUNCE] = new.debounce_ms - 7;
    }
    let snap = |s: &Settings| s.extras.get("angle_snap").copied();
    if let Some(on) = snap(new).filter(|v| snap(cur) != Some(*v)) {
        // the vendor tool writes the whole byte; an "off" byte is left alone
        if on != 0 {
            out[O_SNAP] = SNAP_ON;
        } else if out[O_SNAP] & SNAP_ON != 0 {
            out[O_SNAP] = 0;
        }
    }
    out
}

// ---------- driver ----------

pub struct Thermaltake {
    dev: Option<hid::Device>,
    channel: Channel,
    pid: Option<u16>,
    present: Vec<u16>,
    firmware: Option<u8>,
    /// The block a profile write may differ from (only its settings bytes): set right before a write.
    base: Option<(u8, Vec<u8>)>,
    /// Profiles saved to `mouse-backup` since the mouse was opened.
    saved: Vec<u8>,
    next_refresh: Instant,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for Thermaltake {
    fn default() -> Self {
        Thermaltake {
            dev: None,
            channel: Channel::Config,
            pid: None,
            present: Vec::new(),
            firmware: None,
            base: None,
            saved: Vec::new(),
            next_refresh: Instant::now(),
            #[cfg(test)]
            sim: None,
        }
    }
}

impl Thermaltake {
    fn opened(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return self.pid.is_some();
        }
        self.dev.is_some()
    }

    fn scan(&self) -> Vec<u16> {
        let plugged = hid::pids_of(VID);
        MODELS.iter().map(|m| m.0).filter(|p| plugged.contains(p)).collect()
    }

    fn settle(&self, ms: u64) {
        #[cfg(test)]
        if self.sim.is_some() {
            return;
        }
        sleep(Duration::from_millis(ms));
    }

    /// Sends one whitelisted feature report.
    fn send(&mut self, report: u8, p: &[u8]) -> Result<(), String> {
        let base = self.base.as_ref().map(|(n, b)| (*n, b.as_slice()));
        if !allowed(self.channel, report, p, base) {
            let head = &p[..p.len().min(SHORT_LEN)];
            return Err(format!("frame {report:02X} {head:02X?} tidak ada di whitelist Thermaltake"));
        }
        #[cfg(test)]
        if let Some(s) = &mut self.sim {
            return s.set(report, p);
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.set_feature(report, p)
    }

    /// Reads feature report `report` (reads only the two replies this protocol has), zero-padded to its full length.
    fn receive(&mut self, report: u8) -> Result<Vec<u8>, String> {
        let len = match (self.channel, report) {
            (Channel::Config, R_CMD | R_PROFILE) => REPORT_LEN + 1,
            (Channel::Short, R_SHORT) => SHORT_LEN + 1,
            _ => return Err("report ini tidak dibaca".into()),
        };
        #[cfg(test)]
        if let Some(s) = &mut self.sim {
            return s.get(report);
        }
        let mut r = self.dev.as_mut().ok_or("device belum dibuka")?.get_feature(report)?;
        if self.channel == Channel::Config {
            r.resize(r.len().max(len), 0);
        }
        Ok(r)
    }

    fn command(&mut self, c: Cmd, wait: u64) -> Result<(), String> {
        let (report, p) = match self.channel {
            Channel::Config => (R_CMD, payload(Channel::Config, &c)),
            Channel::Short => (R_SHORT, payload(Channel::Short, &c)),
            Channel::None => return Err("mouse ini tidak punya jalur perintah".into()),
        };
        self.send(report, &p)?;
        self.settle(wait);
        Ok(())
    }

    fn command_reply(&mut self) -> Result<Vec<u8>, String> {
        self.receive(if self.channel == Channel::Config { R_CMD } else { R_SHORT })
    }

    fn read_firmware(&mut self) -> Option<u8> {
        self.command(read_firmware(), W_FIRMWARE).ok()?;
        let r = self.command_reply().ok()?;
        parse_firmware(self.channel, &r)
    }

    fn read_active(&mut self) -> Result<u8, String> {
        self.command(read_active(), W_REGISTER)?;
        let r = self.command_reply()?;
        parse_active(self.channel, &r).ok_or_else(|| "mouse tidak memberi profil aktifnya".into())
    }

    fn read_block(&mut self, p: u8) -> Result<Vec<u8>, String> {
        self.command(read_profile(p), W_PROFILE_READ)?;
        let r = self.receive(R_PROFILE)?;
        parse_profile(&r, p).ok_or_else(|| format!("isi profil {} dari mouse rusak", p + 1))
    }

    /// The active profile and its block (config only).
    fn read_current(&mut self) -> Result<(u8, Vec<u8>), String> {
        let p = self.read_active()?;
        Ok((p, self.read_block(p)?))
    }

    /// Writes profile `p` whole inside the flash write window, which is closed even when opening it failed.
    fn write_block(&mut self, p: u8, data: &[u8]) -> Result<(), String> {
        let r = self.command(begin_write(), W_BEGIN).and_then(|_| self.send(R_PROFILE, &profile_write(p, data)));
        self.settle(W_FLASH);
        let end = self.command(end_write(), W_END);
        r.and(end)
    }

    /// Saves profile `p` as read to `mouse-backup` once per connection, before its first write. Nothing is written
    /// when this fails.
    fn backup(&mut self, p: u8, data: &[u8]) -> Result<(), String> {
        if self.saved.contains(&p) {
            return Ok(());
        }
        let fail = |e: String| format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}");
        let config = CONFIG_DIR.get();
        #[cfg(test)]
        let config = self.sim.as_ref().map(|s| &s.dir).or(config);
        let dir = config.ok_or_else(|| fail("folder config tidak ada".into()))?.join("mouse-backup");
        let hex: String = data.iter().map(|b| format!("{b:02X}")).collect();
        let now = crate::history::now();
        let name = format!("{}-profil{}-setting-", CAPS.id, p + 1);
        let path = (0..).map(|i| dir.join(format!("{name}{}.json", now + i))).find(|f| !f.exists()).unwrap_or_default();
        let file = serde_json::json!({ "mouse": CAPS.id, "profile": p + 1, "time": now, "blocks": { "profile": hex } });
        std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, file.to_string()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| fail(e.to_string()))?;
        self.saved.push(p);
        Ok(())
    }

    /// Reads the mouse now and puts what changed in State (quietly). None when nothing could be read.
    fn reread(&mut self, cx: &Ctx) -> Option<Settings> {
        if !self.opened() || self.channel == Channel::None {
            return None;
        }
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let (p, set) = match self.channel {
            Channel::Config => {
                let (p, d) = self.read_current().ok()?;
                (p, Some(settings_of(&d)))
            }
            _ => (self.read_active().ok()?, None),
        };
        let st = cx.state();
        if st.profile != Some(p + 1) || (set.is_some() && st.settings != set) {
            let s = set.clone();
            cx.update_event(
                |st| {
                    st.profile = Some(p + 1);
                    if s.is_some() {
                        st.settings = s;
                    }
                },
                Event::Reread,
            );
        }
        set
    }
}

impl Driver for Thermaltake {
    fn caps(&self) -> &'static Caps {
        match self.channel {
            Channel::Config => &CAPS,
            Channel::Short => &CAPS_SHORT,
            Channel::None => &CAPS_DETECT,
        }
    }

    /// Picks the command path like OpenMouse's registry: config collection, else the 8-byte report, else detected
    /// only. Nothing is sent here.
    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        if present.is_empty() {
            return Connect::Absent;
        }
        let mut last_err = None;
        for &pid in &present {
            let cols = hid::collections(VID, pid);
            let find = |page: u16, usage: u16, len: u16| {
                cols.iter().find(|(_, c)| c.page == page && c.usage == usage && c.feature_len == len).map(|(p, _)| p.clone())
            };
            let paths = [
                (Channel::Config, find(CONFIG_PAGE, CONFIG_USAGE, CONFIG_FEATURE_LEN)),
                (Channel::Short, find(SHORT_PAGE, SHORT_USAGE, SHORT_FEATURE_LEN)),
            ];
            let mut opened = None;
            let mut found = false;
            for (ch, path) in paths {
                let Some(path) = path else { continue };
                found = true;
                // the mouse collection is Windows' own: feature reports still work on a query-only handle
                match hid::Device::open_shared(&path) {
                    Ok(d) => {
                        opened = Some((ch, Some(d)));
                        break;
                    }
                    Err(e) => last_err = Some(e),
                }
            }
            if !found {
                opened = Some((Channel::None, None)); // neither path: shown, nothing sent
            }
            let Some((ch, dev)) = opened else { continue };
            self.dev = dev;
            self.channel = ch;
            self.pid = Some(pid);
            self.present = present.clone();
            self.firmware = None;
            self.base = None;
            self.saved.clear();
            self.next_refresh = Instant::now() + REFRESH_EVERY;
            let name = MODELS.iter().find(|m| m.0 == pid).map_or(CAPS.name, |m| m.1);
            cx.update(|s| {
                s.battery_none = true;
                s.connected = true;
                s.responding = false;
                s.cable = true;
                s.mode = Some(MODE_CABLE.into());
                s.error = None;
                s.firmware = Some(Firmware {
                    name: name.into(),
                    receiver: String::new(),
                    mouse: format!("{pid:04X}"),
                    model: name.into(),
                    max_dpi: DPI_MAX,
                });
            });
            return Connect::Ok;
        }
        let e = last_err.unwrap_or_default();
        cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
        Connect::Failed
    }

    fn is_open(&self) -> bool {
        self.pid.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.pid = None;
        self.base = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if self.channel == Channel::None {
            cx.update(|s| {
                s.responding = true;
                s.error = None;
            });
            return;
        }
        if self.firmware.is_none() {
            self.firmware = self.read_firmware();
        }
        let r = match self.channel {
            Channel::Config => self.read_current().map(|(p, d)| (p, Some(settings_of(&d)))),
            _ => self.read_active().map(|p| (p, None)),
        };
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let fw = self.firmware;
        cx.update(|s| {
            if let (Some(f), Some(v)) = (s.firmware.as_mut(), fw) {
                f.mouse = format!("V1.{v:03}");
            }
            match r {
                Ok((p, set)) => {
                    s.profile = Some(p + 1);
                    s.settings = set;
                    s.responding = true;
                    s.error = None;
                }
                Err(e) => {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                }
            }
        });
    }

    /// No battery (wired). The battery tick is where the settings are read again (the DPI and profile buttons
    /// change them without telling).
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if Instant::now() >= self.next_refresh {
            self.reread(cx);
        }
        None
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if !self.opened() || self.channel != Channel::Config {
            return Ok(None);
        }
        self.reread(cx).map(Some).ok_or_else(|| "Mouse tidak menjawab; tidak ada yang ditulis".into())
    }

    /// Nothing to handle: the mouse sends nothing this driver listens to.
    fn pump(&mut self, _cx: &Ctx) {}

    /// Reads the active profile, writes it back with the fields where `new` differs, and reads it again. A block that
    /// reads back differently is put back as it was.
    fn apply_settings(&mut self, cx: &Ctx, mut new: Settings) -> Result<(), String> {
        if self.channel != Channel::Config || !self.opened() {
            return Err("Mouse ini hanya bisa ganti profil di Wispmouse.".into());
        }
        let (p, old) = self.read_current().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = settings_of(&old);
        let st = cx.state();
        if st.profile.is_some_and(|n| n != p + 1) {
            cx.update(|s| (s.profile, s.settings) = (Some(p + 1), Some(cur)));
            return Err(OTHER_PROFILE.into());
        }
        fill_stages(&old, &cur, &mut new);
        // a polling the list does not have stays as it is (0 = keep)
        let checked = Settings { rate_idx: if new.rate_idx == 0 && cur.rate_idx == 0 { 1 } else { new.rate_idx }, ..new.clone() };
        check_settings(&CAPS, DPI_MAX, &checked, &cur)?;
        let want = plan(&old, &cur, &new);
        if want == old {
            cx.update(|s| (s.profile, s.settings) = (Some(p + 1), Some(cur)));
            return Ok(());
        }
        self.backup(p, &old)?;
        self.base = Some((p, old.clone()));
        let wrote = self.write_block(p, &want);
        let mut after = self.read_block(p);
        let ok = wrote.is_ok() && after.as_ref() == Ok(&want);
        if !ok && after.as_ref() != Ok(&old) {
            // put the old block back (it passes the whitelist: no byte differs from the base)
            let _ = self.write_block(p, &old);
            after = self.read_block(p);
        }
        self.base = None;
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        if let Ok(d) = &after {
            let s = settings_of(d);
            cx.update(|st| {
                st.profile = Some(p + 1);
                st.settings = Some(s);
                st.responding = true;
                st.error = None;
            });
        }
        match (ok, wrote) {
            (true, _) => Ok(()),
            (false, Err(e)) => Err(format!("tulis setting gagal: {e}")),
            (false, Ok(())) => Err("read-back tidak cocok dengan yang ditulis".into()),
        }
    }

    /// `DE 0D 00 00 5p`, close the write window, read the register back; works on both command paths.
    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        if !(1..=PROFILES).contains(&n) || self.channel == Channel::None {
            return Err("Mouse ini tidak punya profil onboard.".into());
        }
        let sent = self.command(write_active(n - 1), W_SWITCH).and_then(|_| self.command(end_write(), W_END));
        let now = self.read_active();
        self.read_all(cx);
        sent.map_err(|e| format!("ganti profil gagal: {e}"))?;
        match now {
            Ok(p) if p + 1 == n => Ok(()),
            Ok(p) => Err(format!("Mouse tetap di profil {}.", p + 1)),
            Err(_) => Err("Mouse tidak mengonfirmasi ganti profil.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
    }

    // First 14 bytes of profiles read from an Iris Optical RGB Miku Edition (firmware byte 0x80), from OpenMouse's
    // index.test.ts; the rest of each block is filler, as there.
    const PROFILE_0_HEAD: [u8; 14] = [0x01, 0x01, 0x04, 0xff, 0x04, 0x75, 0x00, 0x1f, 0x10, 0x04, 0x08, 0x10, 0x20, 0x32];
    const PROFILE_2_HEAD: [u8; 14] = [0x00, 0x01, 0x00, 0xff, 0x01, 0x75, 0x00, 0x1f, 0x43, 0x24, 0x08, 0x10, 0x20, 0x32];

    fn profile_data(head: &[u8]) -> Vec<u8> {
        let mut d: Vec<u8> = (0..PROFILE_LEN).map(|i| ((i * 7 + 3) & 0xff) as u8).collect();
        d[..head.len()].copy_from_slice(head);
        d
    }

    /// A 0x05 reply as Windows hands it back: report id kept, status 0xB0 after it.
    fn profile_reply(p: u8, d: &[u8]) -> Vec<u8> {
        let mut r = vec![0u8; REPORT_LEN + 1];
        r[0] = R_PROFILE;
        r[1] = STATUS_OK;
        r[2] = p;
        r[3] = checksum(d);
        r[4..4 + PROFILE_LEN].copy_from_slice(d);
        r
    }

    fn command_reply(head: &[u8]) -> Vec<u8> {
        let mut r = vec![0u8; REPORT_LEN + 1];
        r[..head.len()].copy_from_slice(head);
        r
    }

    /// The Iris in memory, answering as hid.test.ts's fake device (config) or fake mouse interface (short).
    pub struct Sim {
        pub dir: std::path::PathBuf,
        short: bool,
        profiles: Vec<Vec<u8>>,
        active: u8,
        selected: u8,
        last: Cmd,
        sent: Vec<String>,
        /// The next N profile writes are taken but change nothing.
        deaf: u32,
        /// The next N profile writes store a damaged block.
        corrupt: u32,
        /// `C4 10` is taken but answered with an error.
        nak_begin: bool,
    }

    impl Sim {
        pub fn set(&mut self, report: u8, p: &[u8]) -> Result<(), String> {
            if report == R_PROFILE {
                assert!(!self.short && p.len() == REPORT_LEN);
                self.sent.push(format!("05 {}", hex(&p[..3])));
                let block = p[3..3 + PROFILE_LEN].to_vec();
                assert_eq!(p[2], checksum(&block));
                if self.deaf > 0 {
                    self.deaf -= 1;
                } else if self.corrupt > 0 {
                    self.corrupt -= 1;
                    let mut b = block;
                    b[100] ^= 1;
                    self.profiles[p[1] as usize] = b;
                } else {
                    self.profiles[p[1] as usize] = block;
                }
                return Ok(());
            }
            assert_eq!(p.len(), if self.short { SHORT_LEN } else { REPORT_LEN });
            assert_eq!(report, if self.short { R_SHORT } else { R_CMD });
            self.sent.push(hex(&p[..5]));
            self.last.copy_from_slice(&p[..SHORT_LEN]);
            match p[..2] {
                [0xC4, 0x0C] => self.selected = p[2],
                [0xDE, 0x0D] => self.active = p[4] & 0x0F,
                [0xC4, 0x10] if self.nak_begin => return Err("NAK".into()),
                _ => {}
            }
            Ok(())
        }

        pub fn get(&mut self, report: u8) -> Result<Vec<u8>, String> {
            if report == R_PROFILE {
                return Ok(profile_reply(self.selected, &self.profiles[self.selected as usize]));
            }
            let body: Vec<u8> = match self.last[..2] {
                [0xC4, 0x08] => vec![STATUS_OK, 0x55, 0xAA, 0x80, 0x00, 0x50],
                [0xDF, 0x0D] => vec![STATUS_OK, 0xC0, 0x0D, 0x00, 0x00, 0x50 + self.active],
                _ => return Err("STALL".into()),
            };
            Ok(if self.short {
                let mut r = vec![0u8; SHORT_LEN + 1];
                r[1..1 + body.len()].copy_from_slice(&body);
                r
            } else {
                command_reply(&body)
            })
        }
    }

    impl Drop for Sim {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn sim_mouse(ch: Channel, active: u8) -> (Thermaltake, Ctx) {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!("wisp-tt-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let profiles = [PROFILE_0_HEAD, PROFILE_0_HEAD, PROFILE_2_HEAD, PROFILE_0_HEAD, PROFILE_0_HEAD].iter().map(|h| profile_data(h)).collect();
        let mut d = Thermaltake { channel: ch, pid: Some(PID_IRIS), ..Default::default() };
        d.sim = Some(Sim {
            dir,
            short: ch == Channel::Short,
            profiles,
            active,
            selected: 0,
            last: [0; 8],
            sent: Vec::new(),
            deaf: 0,
            corrupt: 0,
            nak_begin: false,
        });
        let cx = Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_, _| {}) };
        cx.update(|s| s.firmware = Some(Firmware { name: CAPS.name.into(), receiver: String::new(), mouse: "1019".into(), model: CAPS.name.into(), max_dpi: DPI_MAX }));
        d.read_all(&cx);
        (d, cx)
    }

    fn sim(d: &mut Thermaltake) -> &mut Sim {
        d.sim.as_mut().unwrap()
    }

    fn sent(d: &mut Thermaltake) -> Vec<String> {
        std::mem::take(&mut sim(d).sent)
    }

    fn with(cx: &Ctx, f: impl FnOnce(&mut Settings)) -> Settings {
        let mut s = cx.state().settings.unwrap();
        f(&mut s);
        s
    }

    #[test]
    fn frames_match_openmouse() {
        let c = |cmd: Cmd, n: usize| hex(&payload(Channel::Config, &cmd)[..n]);
        assert_eq!(payload(Channel::Config, &read_firmware()).len(), REPORT_LEN);
        assert_eq!(c(read_firmware(), 4), "c4 08 00 00");
        assert_eq!(c(read_profile(3), 4), "c4 0c 03 00");
        assert_eq!(c(begin_write(), 4), "c4 10 00 00");
        assert_eq!(c(end_write(), 4), "c4 00 00 00");
        assert_eq!(c(read_active(), 5), "df 0d 00 00 00");
        assert_eq!(c(write_active(2), 5), "de 0d 00 00 52");
        // the short report carries the first 8 bytes
        assert_eq!(hex(&payload(Channel::Short, &write_active(1))), "de 0d 00 00 51 00 00 00");
        // profile writes: [0, profile, checksum, data, 0], the block plus checksum sums to zero
        let d = profile_data(&PROFILE_0_HEAD);
        let w = profile_write(4, &d);
        assert_eq!((w.len(), hex(&w[..2])), (REPORT_LEN, "00 04".into()));
        assert_eq!(&w[3..3 + PROFILE_LEN], &d[..]);
        assert_eq!(w[2..].iter().fold(0u8, |s, b| s.wrapping_add(*b)), 0);
    }

    #[test]
    fn replies_are_decoded() {
        let c = Channel::Config;
        assert_eq!(parse_firmware(c, &command_reply(&[0xb0, 0x55, 0xaa, 0x80, 0x00, 0x50])), Some(0x80));
        assert_eq!(parse_firmware(c, &command_reply(&[0xb0, 0x00, 0x00, 0x80])), None);
        assert_eq!(parse_firmware(c, &command_reply(&[0x00, 0x55, 0xaa, 0x80])), None);
        assert_eq!(parse_firmware(c, &[0xb0, 0x55]), None);
        assert_eq!(parse_active(c, &command_reply(&[0xb0, 0xc0, 0x0d, 0x00, 0x00, 0x50])), Some(0));
        assert_eq!(parse_active(c, &command_reply(&[0xb0, 0xc0, 0x0d, 0x00, 0x00, 0x53])), Some(3));
        assert_eq!(parse_active(c, &command_reply(&[0xb0, 0xc0, 0x0d, 0x00, 0x00, 0x57])), None);
        assert_eq!(parse_active(c, &command_reply(&[0xb1, 0xc0, 0x0d, 0x00, 0x00, 0x50])), None);
        assert_eq!(parse_active(c, &[0u8; 64]), None);
        assert_eq!(parse_active(c, &[]), None);
        // hidapi-length reply (the transfer the device made): 8 bytes, status first
        assert_eq!(parse_active(c, &[0xb0, 0xc0, 0x0d, 0, 0, 0x52, 0, 0]), Some(2));
        let s = Channel::Short;
        assert_eq!(parse_firmware(s, &[0x00, 0xb0, 0x55, 0xaa, 0x80, 0, 0x50, 0, 0]), Some(0x80));
        assert_eq!(parse_active(s, &[0xb0, 0xc0, 0x0d, 0, 0, 0x52, 0, 0]), Some(2));
        for status in [0, 0xa0, 0xff] {
            assert_eq!(parse_active(s, &[status, 0xc0, 0x0d, 0, 0, 0x50, 0, 0]), None);
            assert_eq!(parse_active(s, &[0, status, 0xc0, 0x0d, 0, 0, 0x50, 0, 0]), None);
        }
    }

    #[test]
    fn profiles_are_checked() {
        let d = profile_data(&PROFILE_0_HEAD);
        let r = profile_reply(0, &d);
        assert_eq!(parse_profile(&r, 0), Some(d.clone()));
        // without the trailing pad (2052 bytes) it still holds everything
        assert_eq!(parse_profile(&r[..r.len() - 1], 0), Some(d.clone()));
        assert_eq!(parse_profile(&r, 1), None);
        let mut bad = r.clone();
        bad[100] ^= 1;
        assert_eq!(parse_profile(&bad, 0), None);
        let zero = profile_reply(0, &[0u8; PROFILE_LEN]);
        for n in [4, 9, 65, PROFILE_LEN + 3] {
            assert_eq!(parse_profile(&zero[..n], 0), None, "{n}");
        }
    }

    #[test]
    fn settings_are_decoded() {
        let s = settings_of(&profile_data(&PROFILE_0_HEAD));
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms), (4, 1, 1, 11)); // 1000 Hz
        assert_eq!(&s.dpi[..4], &[400, 0, 0, 0]);
        assert_eq!(s.extras["angle_snap"], 0);
        let s = settings_of(&profile_data(&PROFILE_2_HEAD));
        assert_eq!(RATES_HZ[s.rate_idx as usize - 1], 2000);
        assert_eq!((s.dpi_count, s.active_stage, s.debounce_ms), (4, 4, 8));
        assert_eq!(&s.dpi[..4], &[3600, 800, 1600, 3200]);
        // 1500 Hz and unknown codes: not in the list (kept); a debounce outside 8..32 ms: kept
        let mut d = profile_data(&PROFILE_0_HEAD);
        (d[O_RATE], d[O_DEBOUNCE]) = (0x10, 0);
        let s = settings_of(&d);
        assert_eq!((s.rate_idx, s.debounce_ms), (0, DEB_KEEP));
    }

    /// OpenMouse's "applying settings keeps every byte it does not own".
    #[test]
    fn plan_matches_openmouse() {
        let d = profile_data(&PROFILE_0_HEAD);
        let cur = settings_of(&d);
        let mut new = cur.clone();
        new.rate_idx = 3; // 500 Hz
        new.dpi_count = 3;
        new.dpi[..3].copy_from_slice(&[800, 1600, 3200]);
        new.active_stage = 2;
        new.debounce_ms = 16;
        new.extras.insert("angle_snap".into(), 1);
        let next = plan(&d, &cur, &new);
        assert_eq!(hex(&next[..14]), "02 01 80 ff 09 75 00 1f 31 08 10 20 20 32");
        assert_eq!(&next[14..], &d[14..]);
        // turning off what is already off leaves the factory 0x04
        let mut off = cur.clone();
        off.extras.insert("angle_snap".into(), 0);
        assert_eq!(plan(&d, &cur, &off)[O_SNAP], 0x04);
        let on = settings_of(&next);
        let mut off = on.clone();
        off.extras.insert("angle_snap".into(), 0);
        assert_eq!(plan(&next, &on, &off)[O_SNAP], 0x00);
        // fewer stages with the active one inside
        let d2 = profile_data(&PROFILE_2_HEAD);
        let c2 = settings_of(&d2);
        let mut two = c2.clone();
        (two.dpi_count, two.active_stage) = (2, 2);
        two.dpi[..2].copy_from_slice(&[400, 800]);
        assert_eq!(plan(&d2, &c2, &two)[O_LEVELS], 0x21);
        // a change that does not touch the stages keeps the level byte as stored, even an odd one
        let mut odd = d.clone();
        odd[O_LEVELS] = 0x50;
        let co = settings_of(&odd);
        let mut p = co.clone();
        (p.rate_idx, p.debounce_ms) = (3, 9);
        assert_eq!(plan(&odd, &co, &p)[O_LEVELS], 0x50);
    }

    #[test]
    fn whitelist() {
        let cfg = |c: Cmd| allowed(Channel::Config, R_CMD, &payload(Channel::Config, &c), None);
        let short = |c: Cmd| allowed(Channel::Short, R_SHORT, &c, None);
        for c in [read_firmware(), read_active(), end_write(), begin_write(), read_profile(0), read_profile(4), write_active(0), write_active(4)] {
            assert!(cfg(c), "{c:02X?}");
        }
        for c in [read_firmware(), read_active(), end_write(), write_active(2)] {
            assert!(short(c), "{c:02X?}");
        }
        // profile blocks never on the short report
        assert!(!short(begin_write()) && !short(read_profile(0)));
        // live colour, macro read, other registers, profile 6, garbage after a command
        for c in [[0xC4, 0x16, 0xE1, 0xFF, 1, 2, 3, 0], [0xC4, 0x0B, 0, 0, 0, 0, 0, 0], [0xDF, 0x0E, 0, 0, 0, 0, 0, 0], [0xDE, 0x0C, 0, 0, 0x50, 0, 0, 0]] {
            assert!(!cfg(c) && !short(c), "{c:02X?}");
        }
        assert!(!cfg(write_active(5)) && !cfg(read_profile(5)) && !cfg([0xDE, 0x0D, 0, 0, 0x40, 0, 0, 0]));
        let mut p = payload(Channel::Config, &read_firmware());
        p[100] = 1;
        assert!(!allowed(Channel::Config, R_CMD, &p, None));
        // commands on the wrong report / channel, other reports
        assert!(!allowed(Channel::Config, R_SHORT, &read_firmware(), None));
        assert!(!allowed(Channel::None, R_CMD, &payload(Channel::Config, &read_firmware()), None));
        for r in [0x04, 0x06] {
            assert!(!allowed(Channel::Config, r, &payload(Channel::Config, &read_firmware()), None));
        }
        // profile writes: only the settings bytes may differ from the block read, with values the mouse takes
        let d = profile_data(&PROFILE_0_HEAD);
        let ok = |b: &[u8], base: Option<(u8, &[u8])>| allowed(Channel::Config, R_PROFILE, &profile_write(0, b), base);
        assert!(ok(&d, Some((0, &d))));
        assert!(!ok(&d, None) && !ok(&d, Some((1, &d))));
        assert!(!allowed(Channel::Short, R_PROFILE, &profile_write(0, &d), Some((0, &d))));
        let changed = |i: usize, v: u8| {
            let mut b = d.clone();
            b[i] = v;
            ok(&b, Some((0, &d)))
        };
        assert!(changed(O_RATE, 0x02) && changed(O_RATE, 0x00) && !changed(O_RATE, 0x10) && !changed(O_RATE, 0x03));
        assert!(changed(O_SNAP, 0x80) && changed(O_SNAP, 0) && !changed(O_SNAP, 0x84));
        assert!(changed(O_DEBOUNCE, 1) && changed(O_DEBOUNCE, 25) && !changed(O_DEBOUNCE, 26) && !changed(O_DEBOUNCE, 0));
        assert!(changed(O_LEVELS, 0x31) && !changed(O_LEVELS, 0x13) && !changed(O_LEVELS, 0x50) && !changed(O_LEVELS, 0x00));
        assert!(changed(O_DPI, 50) && !changed(O_DPI, 51) && !changed(O_DPI + 3, 0));
        // lighting, buttons, name: never
        for i in [1, 3, 5, 13, 48, 160, 1320, 2001, 2047] {
            assert!(!changed(i, d[i].wrapping_add(1)), "{i}");
        }
        let mut bad = profile_write(0, &d);
        bad[2] ^= 1;
        assert!(!allowed(Channel::Config, R_PROFILE, &bad, Some((0, &d))));
    }

    #[test]
    fn read_all_reads_the_active_profile() {
        let (mut d, cx) = sim_mouse(Channel::Config, 2);
        let st = cx.state();
        assert_eq!(st.profile, Some(3));
        let s = st.settings.unwrap();
        assert_eq!((RATES_HZ[s.rate_idx as usize - 1], s.dpi_count, s.active_stage, s.debounce_ms), (2000, 4, 4, 8));
        assert_eq!(st.firmware.unwrap().mouse, "V1.128");
        assert_eq!(sent(&mut d), ["c4 08 00 00 00", "df 0d 00 00 00", "c4 0c 02 00 00"]);
    }

    /// OpenMouse's "a setting rewrites the active profile inside a write window and reads it back".
    #[test]
    fn apply_writes_the_block_and_reads_it_back() {
        let (mut d, cx) = sim_mouse(Channel::Config, 0);
        sent(&mut d);
        let before = sim(&mut d).profiles[0].clone();
        d.apply_settings(&cx, with(&cx, |s| s.rate_idx = 3)).unwrap();
        let mut want = before.clone();
        want[0] = 0x02;
        assert_eq!(
            sent(&mut d),
            ["df 0d 00 00 00", "c4 0c 00 00 00", "c4 10 00 00 00", &format!("05 00 00 {:02x}", checksum(&want)), "c4 00 00 00 00", "c4 0c 00 00 00"]
        );
        assert_eq!(sim(&mut d).profiles[0], want);
        assert_eq!(sim(&mut d).profiles[1], profile_data(&PROFILE_0_HEAD)); // other profiles untouched
        assert_eq!(cx.state().settings.unwrap().rate_idx, 3);
        // the profile was backed up before its first write
        let dir = sim(&mut d).dir.join("mouse-backup");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        // the same value again sends no write
        d.apply_settings(&cx, with(&cx, |s| s.rate_idx = 3)).unwrap();
        assert_eq!(sent(&mut d), ["df 0d 00 00 00", "c4 0c 00 00 00"]);
    }

    #[test]
    fn stages_debounce_and_snap() {
        let (mut d, cx) = sim_mouse(Channel::Config, 0);
        // three stages: the new ones take what the table holds
        d.apply_settings(&cx, with(&cx, |s| s.dpi_count = 3)).unwrap();
        assert_eq!(&cx.state().settings.unwrap().dpi[..3], &[400, 800, 1600]);
        d.apply_settings(&cx, with(&cx, |s| (s.dpi[2], s.active_stage) = (2500, 3))).unwrap();
        d.apply_settings(&cx, with(&cx, |s| s.debounce_ms = 12)).unwrap();
        d.apply_settings(&cx, with(&cx, |s| _ = s.extras.insert("angle_snap".into(), 1))).unwrap();
        let s = cx.state().settings.unwrap();
        assert_eq!((&s.dpi[..3], s.active_stage, s.debounce_ms, s.extras["angle_snap"]), (&[400, 800, 2500][..], 3, 12, 1));
        assert_eq!(hex(&sim(&mut d).profiles[0][..13]), "01 01 80 ff 05 75 00 1f 32 04 08 19 20");
        // out of range: refused before anything is sent
        sent(&mut d);
        assert!(d.apply_settings(&cx, with(&cx, |s| s.dpi[0] = 5100)).is_err());
        assert!(d.apply_settings(&cx, with(&cx, |s| s.debounce_ms = 33)).is_err());
        assert!(d.apply_settings(&cx, with(&cx, |s| s.dpi_count = 5)).is_err());
        assert!(!sent(&mut d).iter().any(|f| f.starts_with("c4 10") || f.starts_with("05")));
    }

    #[test]
    fn a_block_the_mouse_did_not_keep_is_put_back() {
        let (mut d, cx) = sim_mouse(Channel::Config, 0);
        let before = sim(&mut d).profiles[0].clone();
        sim(&mut d).corrupt = 1;
        let e = d.apply_settings(&cx, with(&cx, |s| s.rate_idx = 2)).unwrap_err();
        assert!(e.contains("read-back"), "{e}");
        let f = sent(&mut d);
        assert_eq!(f.iter().filter(|f| f.starts_with("05")).count(), 2);
        assert_eq!(f.last().unwrap(), "c4 0c 00 00 00");
        assert_eq!(sim(&mut d).profiles[0], before);
        assert_eq!(cx.state().settings.unwrap().rate_idx, 4);
        // writes that change nothing: nothing to put back
        sim(&mut d).deaf = 1;
        assert!(d.apply_settings(&cx, with(&cx, |s| s.rate_idx = 2)).is_err());
        assert_eq!(sent(&mut d).iter().filter(|f| f.starts_with("05")).count(), 1);
        assert_eq!(sim(&mut d).profiles[0], before);
    }

    #[test]
    fn the_write_window_is_closed_after_an_error() {
        let (mut d, cx) = sim_mouse(Channel::Config, 0);
        sim(&mut d).nak_begin = true;
        sent(&mut d);
        assert!(d.apply_settings(&cx, with(&cx, |s| s.rate_idx = 3)).unwrap_err().contains("NAK"));
        let f = sent(&mut d);
        assert_eq!(&f[2..4], ["c4 10 00 00 00", "c4 00 00 00 00"]);
        assert!(!f.iter().any(|f| f.starts_with("05")));
    }

    #[test]
    fn another_profile_on_the_mouse_is_not_written() {
        let (mut d, cx) = sim_mouse(Channel::Config, 0);
        let s = with(&cx, |s| s.rate_idx = 3);
        sim(&mut d).active = 2; // the profile button was pressed meanwhile
        sent(&mut d);
        assert_eq!(d.apply_settings(&cx, s).unwrap_err(), OTHER_PROFILE);
        assert_eq!(sent(&mut d), ["df 0d 00 00 00", "c4 0c 02 00 00"]);
        assert_eq!(cx.state().profile, Some(3));
    }

    #[test]
    fn profiles_switch_on_both_paths() {
        let (mut d, cx) = sim_mouse(Channel::Config, 0);
        sent(&mut d);
        d.set_profile(&cx, 4).unwrap();
        assert_eq!(sim(&mut d).active, 3);
        assert_eq!(&sent(&mut d)[..3], ["de 0d 00 00 53", "c4 00 00 00 00", "df 0d 00 00 00"]);
        assert_eq!(cx.state().profile, Some(4));
        assert!(d.set_profile(&cx, 6).is_err());
        // the 8-byte report: firmware, profile and switching only
        let (mut d, cx) = sim_mouse(Channel::Short, 1);
        assert_eq!((cx.state().profile, cx.state().settings), (Some(2), None));
        assert_eq!(cx.state().firmware.unwrap().mouse, "V1.128");
        d.set_profile(&cx, 5).unwrap();
        assert_eq!(sim(&mut d).active, 4);
        assert!(d.apply_settings(&cx, crate::protocol::DEFAULT_SETTINGS).is_err());
        assert_eq!(
            sent(&mut d),
            ["c4 08 00 00 00", "df 0d 00 00 00", "de 0d 00 00 54", "c4 00 00 00 00", "df 0d 00 00 00", "df 0d 00 00 00"]
        );
        assert_eq!(d.caps().id, CAPS.id);
        assert!(!d.caps().settings && d.caps().onboard.profiles == PROFILES);
    }

    #[test]
    fn without_a_command_path_nothing_is_sent() {
        let (mut d, cx) = sim_mouse(Channel::None, 0);
        assert!(cx.state().responding);
        assert!(d.set_profile(&cx, 2).is_err());
        assert!(d.apply_settings(&cx, crate::protocol::DEFAULT_SETTINGS).is_err());
        assert_eq!(d.fresh_settings(&cx), Ok(None));
        assert!(sent(&mut d).is_empty());
        assert_eq!(d.caps().onboard.profiles, 0);
    }

    #[test]
    fn fresh_settings_and_refresh_read_the_mouse() {
        let (mut d, cx) = sim_mouse(Channel::Config, 0);
        sim(&mut d).active = 2;
        let s = d.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((s.dpi_count, cx.state().profile), (4, Some(3)));
        sim(&mut d).active = 1;
        d.next_refresh = Instant::now();
        assert_eq!(d.read_battery(&cx), None);
        assert_eq!(cx.state().profile, Some(2));
    }

    #[test]
    fn caps_fit_the_protocol() {
        assert!(Thermaltake::default().family().is_empty());
        assert_eq!(RATES.map(|r| r.1), RATES_HZ);
        assert!(RATES_HZ.iter().all(|&r| r < 8000));
        assert_eq!((DEBOUNCE_MS[0], DEBOUNCE_MS[24]), (DEB_MIN, DEB_MAX));
        for c in [&CAPS, &CAPS_SHORT, &CAPS_DETECT] {
            assert_eq!((c.id, c.usb_ids), ("thermaltake-iris", &[(VID, PID_IRIS)][..]));
            assert!(!c.buttons && !c.macros && c.onboard.lighting.is_none() && !c.onboard.save_permanent);
        }
        // every planned value passes the whitelist against the block it came from
        let d = profile_data(&PROFILE_2_HEAD);
        let cur = settings_of(&d);
        for r in 1..=RATES.len() as u8 {
            for deb in DEBOUNCE_MS {
                let new = Settings { rate_idx: r, debounce_ms: deb, ..cur.clone() };
                assert!(allowed(Channel::Config, R_PROFILE, &profile_write(2, &plan(&d, &cur, &new)), Some((2, &d))));
            }
        }
    }

    /// Behind the code that talks to Windows, which leaves the zero in front of these reports out of its count. Only the
    /// 8-byte path has no report ID.
    #[test]
    fn short_answers_through_windows() {
        let mut s = sim_mouse(Channel::Short, 1).0.sim.take().unwrap();
        let cols = [crate::replay::col(SHORT_PAGE, SHORT_USAGE, 8, 0, SHORT_FEATURE_LEN)];
        let _m = crate::replay::feature_mouse(VID, PID_IRIS, "", &cols, move |f| match f {
            Some(f) => {
                s.set(R_SHORT, f).unwrap();
                vec![]
            }
            None => s.get(R_SHORT).unwrap()[1..].to_vec(),
        });
        let mut b = crate::device::Bench::new();
        assert!(b.connect(), "{:?}", b.state());
        let was = b.state();
        assert_eq!((was.responding, was.profile, was.error), (true, Some(2), None));
        assert_eq!(was.firmware.unwrap().mouse, "V1.128");
        assert_eq!(b.command(|r| crate::device::Cmd::SetProfile(5, r)).unwrap().profile, Some(5));
    }
}
