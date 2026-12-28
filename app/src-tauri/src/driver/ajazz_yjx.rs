//! AJAZZ AJ199 / AJ139 / AJ179 mice with a YJX chip (`ajazz-yjx`). Untested on a real mouse here: `verified: false`.
//! See docs/ajazz-yjx-protocol.md.
//!
//! Proven from the official web configurator ajazz.yjx2012.com (protocol "A", read, never run). For the AJ199 Max the
//! frames also agree with github.com/xcvbn13/aj199-max-carbon-fiber-linux (MIT), which its author ran on that mouse; the
//! sample reply in the tests is from there. No code was copied.
//!
//! Same chip and frames as the Noir E1/S1, whose helpers are used here (`noir.rs`). What differs:
//! - VID 0xA8A4 (cable) / 0xA8A5 (receiver), PID 0x2266, some models also 0x2255 (then only by product name).
//! - `55 52 01 00 1A` gives a 14-digit firmware id, which names the model: not in the table = not controlled.
//! - settings write header byte 5 is 0x30 and bytes 54/55 (wake, Bluetooth sleep) are copied as read: for "AJAZZ Mouse"
//!   the configurator reads the wake switch from one byte, writes it to the other and hides the switch.
//! - buttons use length byte 0x20 and other constant records after the DPI button.
//! - the configurator shows debounce, LOD and eSports mode only for some models (`Model::full`), a light for others.
//!
//! Never: firmware update, pairing ("match"), its factory reset and macro reset.

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::noir::{self, Frame, Records, DISABLED, DPI_BUTTON, DPI_CYCLE, DPI_SWITCH, LEN, MACRO_COMMIT, MACRO_MODE_ANY, MACRO_WR};
use super::noir::{O_COUNT, O_DEBOUNCE, O_DPI, O_LIGHT, O_RATE, O_SCROLL, O_STAGE, RATES, RD_BTN, READ_TRIES, REPLY_TIMEOUT, WRITE_PAUSE, WR_BTN, WR_SET};
use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Limits, Onboard, CONFIG_DIR, RAW_BUTTON, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{self, Battery, Button, Firmware, Settings, DEFAULT_BUTTONS, MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE};

const PID: u16 = 0x2266;
/// Shared with the Spirit, NOVA, ATLAS Lite and Noir: opened only when the product name is an AJAZZ one.
const PID_SHARED: u16 = 0x2255;

const LIGHT: u8 = 0x21;
const MODEL: u8 = 0x52;

const O_LOD: usize = 49;
const O_SENSOR: usize = 50;
const O_SLEEP: usize = 52;
const O_HIGH: usize = 53;
const O_LAST: usize = 55;
/// The sensor switches of the page; other bits of the byte stay as read.
const SENSOR: [(&str, u8); 3] = [("angle_snap", 0x01), ("ripple", 0x10), ("motion_sync", 0x20)];

const DPI_MIN: u16 = 50;
const DPI_STEP: u16 = 50;
const DEBOUNCE_MAX: u8 = 20;

const HEAD_SET: [u8; 9] = [0x55, WR_SET, 0xAE, 0x0A, 0x30, 1, 1, 1, 0];
const HEAD_BTN: [u8; 8] = [0x55, WR_BTN, 0xA5, 0x22, 0x20, 0, 0, 0];
/// Constant records of every setMouseKeys frame: the wheel after the six buttons, and one at 52.
const WHEEL: [u8; 8] = [0x21, 0x38, 1, 0, 0x21, 0x38, 0xFF, 0];
const LAST: [u8; 4] = [0x21, 0x61, 0, 0];

/// (Wispmouse mode, wire type): onceMacro 0, cycleWhileHolding 2, loopSameKeysPressed 4, loopOtherKeysPressed 3.
const MACRO_MODES: [(u8, u8); 4] = [(MACRO_MODE_COUNT, 0), (MACRO_MODE_HOLD, 2), (MACRO_MODE_TOGGLE, 4), (MACRO_MODE_ANY, 3)];

/// Which light the page offers.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Lamp {
    None,
    Colours,
    /// AJ139 V2 GT: its own list.
    Effects,
}

struct Model {
    /// Firmware id (`55 52` reply).
    id: &'static str,
    name: &'static str,
    max_dpi: u16,
    /// Debounce, LOD and eSports mode (the page's `tL` list).
    full: bool,
    lamp: Lamp,
    /// The DPI button can be remapped (setMouseKeys fills six records for "AJ139 V2 MC").
    dpi_button: bool,
}

const fn model(id: &'static str, name: &'static str, max_dpi: u16, full: bool, lamp: Lamp, dpi_button: bool) -> Model {
    Model { id, name, max_dpi, full, lamp, dpi_button }
}

/// The page's protocol "A" models.
static MODELS: [Model; 12] = [
    model("20250830111206", "AJAZZ AJ199 Max", 32000, true, Lamp::Colours, false),
    model("20250902185606", "AJAZZ Mouse (PAW3311)", 24000, false, Lamp::Colours, false),
    model("20261203105606", "AJAZZ Mouse (PAW3315)", 36000, false, Lamp::Colours, false),
    model("20250903170105", "AJAZZ AJ139 V2 MC", 24000, false, Lamp::None, true),
    model("20260924151905", "AJAZZ AJ139 V2 MC (PAW3315)", 36000, false, Lamp::None, true),
    model("20261126113605", "AJAZZ AJ139 V2 GT", 32000, false, Lamp::Effects, false),
    model("20251009180436", "AJAZZ AJ139P V3 MC", 24000, false, Lamp::None, false),
    model("20260313140122", "AJAZZ AJ139P V3 NEO", 32000, false, Lamp::None, false),
    model("20251008133336", "AJAZZ AJ139P V3 MAX", 32000, true, Lamp::None, false),
    model("20251010140336", "AJAZZ AJ139P V3 MC Lite", 12000, false, Lamp::None, false),
    model("20260123135105", "AJAZZ AJ139P V2 NEO", 36000, true, Lamp::None, false),
    model("20251226101006", "AJAZZ AJ179P V3 MC", 24000, false, Lamp::None, false),
];

const NAMES: &[&str] = &[
    "AJAZZ AJ199 Max", "AJAZZ Mouse (PAW3311)", "AJAZZ Mouse (PAW3315)", "AJAZZ AJ139 V2 MC", "AJAZZ AJ139 V2 MC (PAW3315)",
    "AJAZZ AJ139 V2 GT", "AJAZZ AJ139P V3 MC", "AJAZZ AJ139P V3 NEO", "AJAZZ AJ139P V3 MAX", "AJAZZ AJ139P V3 MC Lite",
    "AJAZZ AJ139P V2 NEO", "AJAZZ AJ179P V3 MC",
];

// ---------- caps ----------

/// Minutes of the page's 0..100 slider (0 = "never sleep"); a value set elsewhere stays as read.
const SLEEP: &[(u16, &str)] = &[
    (0, "Mati"), (1, "1 mnt"), (2, "2 mnt"), (3, "3 mnt"), (5, "5 mnt"), (10, "10 mnt"), (15, "15 mnt"), (20, "20 mnt"),
    (30, "30 mnt"), (45, "45 mnt"), (60, "60 mnt"), (100, "100 mnt"),
];
const COLOURS: &[(u16, &str)] = &[
    (0, "Mati"), (1, "Merah"), (2, "Hijau"), (3, "Biru"), (4, "Cyan"), (5, "Kuning"), (6, "Ungu"), (7, "Putih"),
    (8, "Kedip satu warna"), (9, "Warna bernapas"),
];
const EFFECTS: &[(u16, &str)] = &[
    (6, "Mati"), (0, "Gelombang"), (1, "Neon"), (2, "Kilat berkeliling"), (3, "Yoyo"), (4, "Kilat searah"), (5, "Napas berputar"),
];

const LOD_X: Extra = Extra { key: "lod", label: "Lift-off distance", options: &[(1, "1 mm"), (2, "2 mm")] };
const RIPPLE_X: Extra = Extra { key: "ripple", label: "Ripple control", options: TOGGLE };
const SNAP_X: Extra = Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE };
const SYNC_X: Extra = Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE };
const HIGH_X: Extra = Extra { key: "performance", label: "Mode kompetitif", options: TOGGLE };
const SLEEP_X: Extra = Extra { key: "sleep", label: "Tidur setelah", options: SLEEP };
const COLOURS_X: Extra = Extra { key: "light_effect", label: "Efek lampu", options: COLOURS };
const EFFECTS_X: Extra = Extra { key: "light_effect", label: "Efek lampu", options: EFFECTS };

const ONBOARD: Onboard = Onboard {
    // left is locked by the page (`leftBtnNoChange`); the DPI button only where `Model::dpi_button`
    remappable: &[1, 2, 3, 4, DPI_BUTTON],
    button_actions: &noir::ACTIONS,
    macro_slots: noir::MACRO_SLOTS as u8,
    macro_max_events: noir::MACRO_EVENTS as u8,
    macro_max_delay: noir::MACRO_DELAY,
    macro_modes: &[MACRO_MODES[0].0, MACRO_MODES[1].0, MACRO_MODES[2].0, MACRO_MODES[3].0],
    macro_max_count: 255,
    macro_whole_pool: true,
    ..super::NO_ONBOARD
};

const fn caps(dpi_max: u16, debounce_max: u8, extras: &'static [Extra]) -> Caps {
    Caps {
        id: "ajazz-yjx",
        name: "AJAZZ",
        models: NAMES,
        verified: false,
        settings: true,
        dpi_min: DPI_MIN,
        dpi_max,
        dpi_step: DPI_STEP,
        rates_hz: RATES,
        debounce_max,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 6,
        scroll_reverse: true,
        buttons: true,
        macros: true,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard: ONBOARD,
        // a web page: no process to watch
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &[(noir::VID_CABLE, PID), (noir::VID_DONGLE, PID), (noir::VID_CABLE, PID_SHARED), (noir::VID_DONGLE, PID_SHARED)],
    }
}

/// AJ199 Max, and what is shown before a mouse is known.
pub static CAPS: Caps = caps(32000, DEBOUNCE_MAX, &[LOD_X, RIPPLE_X, SNAP_X, SYNC_X, HIGH_X, SLEEP_X, COLOURS_X]);
static CAPS_FULL_DARK: Caps = caps(36000, DEBOUNCE_MAX, &[LOD_X, RIPPLE_X, SNAP_X, SYNC_X, HIGH_X, SLEEP_X]);
static CAPS_COLOURS: Caps = caps(36000, 0, &[RIPPLE_X, SNAP_X, SYNC_X, SLEEP_X, COLOURS_X]);
static CAPS_EFFECTS: Caps = caps(32000, 0, &[RIPPLE_X, SNAP_X, SYNC_X, SLEEP_X, EFFECTS_X]);
static CAPS_DARK: Caps = caps(36000, 0, &[RIPPLE_X, SNAP_X, SYNC_X, SLEEP_X]);

impl Model {
    fn caps(&self) -> &'static Caps {
        match (self.full, self.lamp) {
            (true, Lamp::Colours) => &CAPS,
            (true, _) => &CAPS_FULL_DARK,
            (false, Lamp::Colours) => &CAPS_COLOURS,
            (false, Lamp::Effects) => &CAPS_EFFECTS,
            (false, Lamp::None) => &CAPS_DARK,
        }
    }

    fn has(&self, key: &str) -> bool {
        self.caps().extras.iter().any(|x| x.key == key)
    }
}

/// Caps of every model that offers less than `CAPS`: all but the AJ199 Max (window preview).
#[cfg(test)]
pub fn model_caps() -> Vec<(&'static str, &'static Caps)> {
    MODELS[1..].iter().map(|m| (m.name, m.caps())).collect()
}

/// A product name of an AJAZZ mouse of this family (the page's names).
pub fn is_ajazz(product: &str) -> bool {
    let n = product.to_uppercase();
    ["AJAZZ", "AJ139", "AJ179", "AJ199"].iter().any(|k| n.contains(k))
}

// ---------- frames ----------

fn req_settings() -> Frame {
    noir::req_settings()
}

/// getMouseInfo.
fn req_model() -> Frame {
    noir::frame(&[0x55, MODEL, 1, 0, 0x1A])
}

/// getMouseKeys.
fn req_buttons() -> Frame {
    noir::frame(&[0x55, RD_BTN, 0xA5, 0x0B, 0x20])
}

/// setLightMode.
fn req_light(mode: u8) -> Frame {
    noir::frame(&[0x55, LIGHT, 0, 0, 3, 0, 0, 0, 0, 0, mode])
}

fn req_write_buttons(b: &Records) -> Frame {
    let mut f = noir::frame(&HEAD_BTN);
    f[8..32].copy_from_slice(b.as_flattened());
    f[32..40].copy_from_slice(&WHEEL);
    f[52..56].copy_from_slice(&LAST);
    f
}

/// Firmware id of a `55 52` reply; None = the mouse behind the receiver is asleep, or no such reply.
fn firmware_id(r: &[u8]) -> Option<String> {
    let d = r.get(9..23).filter(|_| r[0] == 0xAA && r[1] == MODEL && r[8] != 0)?;
    d.iter().all(u8::is_ascii_digit).then(|| d.iter().map(|&b| b as char).collect())
}

/// setMouseConfigData for the settings as read: every field at its own place, the bytes between them 0.
fn base_write(r: &Frame) -> Frame {
    let mut f = noir::frame(&HEAD_SET);
    f[O_LIGHT..O_DPI + 12].copy_from_slice(&r[O_LIGHT..O_DPI + 12]);
    f[O_SCROLL..=O_LAST].copy_from_slice(&r[O_SCROLL..=O_LAST]);
    f
}

/// `m` has a DPI it can be set to; another stored value is shown as 0 = keep.
fn dpi_ok(m: &Model, v: u16) -> bool {
    (DPI_MIN..=m.max_dpi).contains(&v) && v % DPI_STEP == 0
}

fn parse(m: &Model, r: &Frame) -> Settings {
    let mut dpi = [0u16; crate::protocol::STAGES];
    for (i, d) in dpi.iter_mut().enumerate().take(6) {
        *d = Some(noir::dpi_at(r, i)).filter(|&v| dpi_ok(m, v)).unwrap_or(0);
    }
    let raw = |key: &str| match key {
        "lod" => r[O_LOD] as u16,
        "sleep" => r[O_SLEEP] as u16,
        "performance" => (r[O_HIGH] & 1) as u16,
        "light_effect" => r[O_LIGHT] as u16,
        k => SENSOR.iter().any(|s| s.0 == k && r[O_SENSOR] & s.1 != 0) as u16,
    };
    Settings {
        rate_idx: r[O_RATE],
        dpi_count: r[O_COUNT],
        active_stage: r[O_STAGE],
        dpi,
        scroll_reversed: r[O_SCROLL] == 1,
        debounce_ms: r[O_DEBOUNCE],
        // a value the window has no choice for is left out, and so kept
        extras: m.caps().extras.iter().map(|x| (x, raw(x.key))).filter(|(x, v)| x.accepts(*v)).map(|(x, v)| (x.key.to_string(), v)).collect(),
    }
}

/// The write frame for `new`: the reply `r` with only the fields that differ from what it shows.
/// `cable`: the page offers no polling choice there.
fn patch(m: &Model, r: &Frame, new: &Settings, cable: bool) -> Result<Frame, String> {
    let cur = parse(m, r);
    let mut f = base_write(r);
    if new.dpi_count != cur.dpi_count {
        return Err("jumlah stage DPI tidak bisa diubah dari sini".into());
    }
    if new.rate_idx != cur.rate_idx {
        if cable {
            return Err("polling hanya bisa diubah lewat 2.4 GHz (app resmi: kabel = 1000 Hz)".into());
        }
        f[O_RATE] = new.rate_idx;
    }
    if new.active_stage != cur.active_stage {
        f[O_STAGE] = new.active_stage;
    }
    for i in 0..6 {
        let (n, c) = (new.dpi[i], cur.dpi[i]);
        if n == c || n == 0 {
            continue;
        }
        if i >= cur.dpi_count as usize {
            return Err(format!("DPI stage {} tidak dipakai mouse", i + 1));
        }
        f[O_DPI + 2 * i..O_DPI + 2 * i + 2].copy_from_slice(&n.to_le_bytes());
    }
    if new.scroll_reversed != cur.scroll_reversed {
        f[O_SCROLL] = new.scroll_reversed as u8;
    }
    if new.debounce_ms != cur.debounce_ms {
        f[O_DEBOUNCE] = new.debounce_ms;
    }
    for (k, &v) in &new.extras {
        if cur.extras.get(k) == Some(&v) {
            continue;
        }
        let v = v as u8;
        match k.as_str() {
            "lod" => f[O_LOD] = v,
            "sleep" => f[O_SLEEP] = v,
            "performance" => f[O_HIGH] = v,
            "light_effect" => f[O_LIGHT] = v,
            k => {
                let bit = SENSOR.iter().find(|s| s.0 == k).ok_or_else(|| format!("setting {k} tidak dikenal"))?.1;
                f[O_SENSOR] = f[O_SENSOR] & !bit | if v != 0 { bit } else { 0 };
            }
        }
    }
    Ok(f)
}

/// `f` is the last read `r` with only fields of this model changed, each to a value the page can set.
fn settings_write_ok(m: &Model, r: &Frame, f: &Frame) -> bool {
    let base = base_write(r);
    let count = r[O_COUNT] as usize;
    let option = |key: &str, v: u8| m.caps().extras.iter().any(|x| x.key == key && x.accepts(v as u16));
    let sensor = SENSOR.iter().fold(0, |a, s| a | s.1);
    (0..LEN).all(|k| f[k] == base[k] || match k {
        O_LIGHT => option("light_effect", f[k]),
        O_RATE => (1..=RATES.len() as u8).contains(&f[k]),
        O_STAGE => (1..=count as u8).contains(&f[k]),
        O_SCROLL => f[k] <= 1,
        O_LOD => option("lod", f[k]),
        O_SENSOR => (f[k] ^ base[k]) & !sensor == 0,
        O_DEBOUNCE => m.full && f[k] <= DEBOUNCE_MAX,
        O_SLEEP => option("sleep", f[k]),
        O_HIGH => option("performance", f[k]),
        k => (O_DPI..O_DPI + 2 * count).contains(&k),
    }) && (0..count).all(|i| noir::dpi_at(f, i) == noir::dpi_at(r, i) || dpi_ok(m, noir::dpi_at(f, i)))
}

// ---------- buttons ----------

fn encode_button(b: Button) -> Option<Button> {
    match b {
        [0x70, slot, count, mode] if (slot as usize) < noir::MACRO_SLOTS && count >= 1 && (mode == MACRO_MODE_COUNT || count == 1) => {
            MACRO_MODES.iter().find(|m| m.0 == mode).map(|m| [0x70, slot, count, m.1])
        }
        [0x10, mods, key, 0] => noir::keyboard_ok(mods, key).then_some(b),
        [0, 0, 0, 0] => Some(DISABLED),
        _ => noir::ACTIONS.iter().any(|a| a.code == b).then_some(b),
    }
}

fn decode_button(r: Button) -> Button {
    let code = match r {
        DPI_SWITCH => return DPI_CYCLE,
        DISABLED => [0; 4],
        [0x70, slot, count, wire] => [0x70, slot, count, MACRO_MODES.iter().find(|m| m.1 == wire).map_or(0xFF, |m| m.0)],
        r => r,
    };
    if encode_button(code) == Some(r) { code } else { [RAW_BUTTON, r[0], r[1], r[2]] }
}

/// The records in the window's eight slots; the wheel has none here, so it shows the stock ones.
fn shown_buttons(b: &Records) -> [Button; 8] {
    std::array::from_fn(|i| b.get(i).map_or(DEFAULT_BUTTONS[i], |r| decode_button(*r)))
}

fn may_remap(m: &Model, i: usize) -> bool {
    (1..=4).contains(&i) || i == DPI_BUTTON && m.dpi_button
}

fn patch_buttons(m: &Model, cur: &Records, new: &[Button; 8]) -> Result<Records, String> {
    let shown = shown_buttons(cur);
    let mut out = *cur;
    for i in (0..8).filter(|&i| new[i] != shown[i] && new[i] != super::UNKNOWN_BUTTON) {
        if !may_remap(m, i) {
            return Err(format!("tombol {} tidak bisa diatur, sama seperti di app resminya", i + 1));
        }
        out[i] = encode_button(new[i]).ok_or_else(|| format!("aksi tombol {} tidak dikenal", i + 1))?;
    }
    Ok(out)
}

fn buttons_write_ok(m: &Model, old: &Records, f: &Frame) -> bool {
    let new: Records = std::array::from_fn(|i| noir::record(f, i));
    *f == req_write_buttons(&new) && (0..6).all(|i| new[i] == old[i] || may_remap(m, i) && decode_button(new[i])[0] != RAW_BUTTON)
}

// ---------- driver ----------

struct Path {
    path: String,
    dongle: bool,
}

/// Config collections plugged in, cable first. Lists and name queries only.
fn scan() -> Vec<Path> {
    let present = hid::present_ids();
    let mut out = Vec::new();
    for &(vid, pid) in CAPS.usb_ids.iter().filter(|id| present.contains(id)) {
        for (path, name) in hid::find_named(vid, pid, noir::USAGE_PAGE, Some(noir::USAGE)) {
            if pid == PID || is_ajazz(&name) {
                out.push(Path { path, dongle: vid == noir::VID_DONGLE });
            }
        }
    }
    out.sort_by_key(|p| p.dongle);
    out
}

fn presence(p: &[Path]) -> (bool, bool) {
    (p.iter().any(|p| p.dongle), p.iter().any(|p| !p.dongle))
}

#[derive(Default)]
pub struct AjazzYjx {
    dev: Option<hid::Device>,
    model: Option<&'static Model>,
    dongle: bool,
    present: (bool, bool),
    /// Settings and buttons as read last: a write must be them with only the user's fields changed.
    last: Option<Frame>,
    last_buttons: Option<Records>,
    /// This mouse's original settings and buttons are on disk.
    saved: bool,
    /// DPI button press not handled yet: (stage, rate code).
    notified: Option<(u8, u8)>,
    bat_note: Option<Battery>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl AjazzYjx {
    /// The open mouse's model; nothing but reads is sent without one.
    fn known(&self) -> Result<&'static Model, String> {
        self.model.ok_or_else(|| "model AJAZZ belum dikenal".into())
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }

    fn note(&mut self, r: &[u8]) {
        if let Some(n) = noir::parse_notify(r) {
            self.notified = Some(n);
        } else if let Some(b) = noir::parse_battery(r) {
            self.bat_note = Some(b);
        }
    }

    /// Everything this driver may send.
    fn allowed(&self, f: &Frame) -> bool {
        if [req_model(), req_settings(), req_buttons(), noir::req_battery(), noir::req_firmware()].contains(f) {
            return true;
        }
        let Some(m) = self.model else { return false };
        match f[1] {
            WR_SET => self.last.is_some_and(|r| settings_write_ok(m, &r, f)),
            WR_BTN => self.last_buttons.is_some_and(|b| buttons_write_ok(m, &b, f)),
            LIGHT => *f == req_light(f[10]) && m.caps().extras.iter().any(|x| x.key == "light_effect" && x.accepts(f[10] as u16)),
            // same macro memory and frames as the Noir's
            MACRO_WR | MACRO_COMMIT => noir::allowed(f),
            _ => false,
        }
    }

    fn send(&mut self, f: &Frame) -> Result<(), String> {
        if !self.allowed(f) {
            return Err(format!("perintah {:02X} tidak ada di whitelist AJAZZ", f[1]));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            sim.take(f);
            return Ok(());
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; LEN + 1];
        let mut seen = Vec::new();
        for _ in 0..noir::MAX_DRAIN {
            match dev.read_timeout(&mut buf, 0) {
                Ok(n) if n > 0 => seen.push(noir::strip(&buf[..n]).to_vec()),
                _ => break,
            }
        }
        let res = dev.write_report(0, f).map(|_| ());
        seen.iter().for_each(|r| self.note(r));
        res
    }

    /// Waits for `AA <cmd>`; notifications seen meanwhile are kept.
    fn reply(&mut self, cmd: u8) -> Result<Vec<u8>, String> {
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.reply.take().filter(|r| r[1] == cmd).map(|r| r.to_vec()).ok_or("mouse tidak merespon".into());
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; LEN + 1];
        let mut seen = Vec::new();
        let end = Instant::now() + REPLY_TIMEOUT;
        let mut out = Err("mouse tidak merespon (sleep / jauh dari dongle?)".to_string());
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            match dev.read_timeout(&mut buf, left.as_millis().max(1) as i32) {
                Ok(0) => break,
                Ok(n) => {
                    let r = noir::strip(&buf[..n]).to_vec();
                    if r.len() >= 2 && r[..2] == [0xAA, cmd] {
                        out = Ok(r);
                        break;
                    }
                    seen.push(r);
                }
                Err(e) => {
                    out = Err(e);
                    break;
                }
            }
        }
        seen.iter().for_each(|r| self.note(r));
        out
    }

    /// Sends a read until `check` takes its answer.
    fn read<T>(&mut self, f: &Frame, check: impl Fn(&[u8]) -> Result<T, String>) -> Result<T, String> {
        let mut last = String::new();
        for attempt in 0..READ_TRIES {
            if attempt > 0 {
                sleep(Duration::from_millis(120));
            }
            match self.send(f).and_then(|_| self.reply(f[1])).and_then(|r| check(&r)) {
                Ok(v) => return Ok(v),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// Asks which model it is. Err: silent, asleep, or one the page does not have.
    fn identify(&mut self) -> Result<&'static Model, String> {
        let id = self.read(&req_model(), |r| firmware_id(r).ok_or_else(|| "mouse AJAZZ sedang tidur, gerakkan mouse-nya".into()))?;
        let m = MODELS.iter().find(|m| m.id == id);
        m.ok_or_else(|| format!("model AJAZZ ini belum dikenal (kode firmware {id})"))
    }

    fn read_settings(&mut self) -> Result<(Frame, Settings), String> {
        let m = self.known()?;
        let r = self.read(&req_settings(), noir::check_reply)?;
        let set = parse(m, &r);
        self.last = Some(r);
        noir::supersede(&mut self.notified, &set);
        Ok((r, set))
    }

    fn read_buttons(&mut self) -> Result<Records, String> {
        let b = self.read(&req_buttons(), noir::button_records)?;
        self.last_buttons = Some(b);
        Ok(b)
    }

    fn write_buttons(&mut self, old: &Records, new: &Records) -> Result<Records, String> {
        self.last_buttons = Some(*old);
        self.send(&req_write_buttons(new))?;
        sleep(WRITE_PAUSE);
        self.read_buttons().map_err(|e| format!("read-back tombol gagal: {e}"))
    }

    /// Saves the settings and buttons before the first button change since the mouse was opened. No file, no write.
    fn backup(&mut self, settings: &Frame, buttons: &Records) -> Result<(), String> {
        if self.saved {
            return Ok(());
        }
        let dir = CONFIG_DIR.get().map(|d| d.join("mouse-backup"));
        #[cfg(test)]
        let dir = self.sim.as_ref().map(|s| s.dir.clone()).or(dir);
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02X}")).collect::<String>();
        let data = serde_json::json!({ "settings": hex(settings), "buttons-1": hex(buttons.as_flattened()) });
        super::yjx::save_copy(dir, CAPS.id, "x", data)?;
        self.saved = true;
        Ok(())
    }

    fn limits(&self, set: &Settings) -> Limits {
        Limits {
            // the page shows a fixed 1000 over the cable: only the stored rate, no choice
            rates_hz: if self.dongle { None } else { RATES.get((set.rate_idx as usize).wrapping_sub(1)).map(|&hz| vec![hz]) },
            remappable: self.model.filter(|m| !m.dpi_button).map(|_| vec![1, 2, 3, 4]),
            ..Default::default()
        }
    }

    fn show(&self, cx: &Ctx, set: Settings) {
        let limits = self.limits(&set);
        cx.update(|s| {
            s.limits = Some(limits);
            s.settings = Some(set);
            s.responding = true;
            s.error = None;
        });
    }

    fn emit(&mut self, cx: &Ctx) {
        if let Some(raw) = self.bat_note.take() {
            let st = cx.state();
            if let Some(b) = noir::battery_shown(raw, st.cable, false, st.battery.as_ref()) {
                cx.update(|s| s.battery = Some(b));
            }
        }
        let Some((stage, rate)) = self.notified.take() else { return };
        let ev = if noir::stage_fits(stage, cx.state().settings.as_ref()) { Event::DpiButton(stage) } else { Event::Changed };
        cx.update_event(
            |s| {
                if let Some(set) = s.settings.as_mut() {
                    if stage <= set.dpi_count {
                        set.active_stage = stage;
                    }
                    if (1..=RATES.len() as u8).contains(&rate) {
                        set.rate_idx = rate;
                    }
                }
                s.responding = true;
            },
            ev,
        );
        // the mouse changed: the next write starts from a new read
        self.last = None;
    }
}

impl Driver for AjazzYjx {
    fn caps(&self) -> &'static Caps {
        self.model.map_or(&CAPS, |m| m.caps())
    }

    /// Cable first. Opened only once the firmware id names a model of the table.
    fn connect(&mut self, cx: &Ctx) -> Connect {
        let paths = scan();
        if paths.is_empty() {
            return Connect::Absent;
        }
        let present = presence(&paths);
        let mut why = String::new();
        for p in paths {
            match hid::Device::open(&p.path) {
                Ok(d) => self.dev = Some(d),
                Err(e) => {
                    why = format!("gagal membuka device: {e}");
                    continue;
                }
            }
            match self.identify() {
                Ok(m) => self.model = Some(m),
                Err(e) => {
                    self.release();
                    why = e;
                    continue;
                }
            }
            (self.dongle, self.present) = (p.dongle, present);
            cx.update(|s| {
                s.connected = true;
                s.responding = false;
                s.cable = present.1;
                s.mode = Some(if p.dongle { noir::MODE_DONGLE } else { noir::MODE_CABLE }.into());
                s.error = None;
            });
            return Connect::Ok;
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
        self.model = None;
        self.last = None;
        self.last_buttons = None;
        self.saved = false;
        self.notified = None;
        self.bat_note = None;
    }

    fn plug_changed(&mut self) -> bool {
        presence(&scan()) != self.present
    }

    fn read_all(&mut self, cx: &Ctx) {
        let Ok(m) = self.known() else { return };
        match self.read_settings() {
            Ok((_, set)) => self.show(cx, set),
            // a silent mouse is not asked for the rest; what is shown stays
            Err(e) => {
                return cx.update(|s| {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                })
            }
        }
        let bat = self.read_battery(cx);
        let buttons = self.read_buttons().ok();
        let version = self.read(&noir::req_firmware(), |r| noir::parse_version(r).ok_or_else(String::new)).unwrap_or_default();
        let receiver = if self.dongle { noir::MODE_DONGLE.to_string() } else { String::new() };
        cx.update(|s| {
            s.firmware = Some(Firmware { name: m.name.into(), receiver, mouse: version, model: m.name.into(), max_dpi: m.max_dpi });
            if bat.is_some() {
                s.battery = bat;
            }
            if let Some(b) = &buttons {
                s.buttons = Some(shown_buttons(b));
            }
        });
        self.emit(cx);
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        self.send(&noir::req_battery()).ok()?;
        let r = self.reply(noir::BATTERY).ok()?;
        let st = cx.state();
        let shown = noir::battery_shown(noir::parse_battery(&r)?, st.cable, false, st.battery.as_ref());
        if shown.is_none() {
            cx.level_is_old();
        }
        shown
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let (_, set) = self.read_settings().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.show(cx, set.clone());
        Ok(Some(set))
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; LEN + 1];
        for _ in 0..noir::MAX_DRAIN {
            let Some(dev) = self.dev.as_mut() else { break };
            match dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(n) => {
                    let r = noir::strip(&buf[..n]).to_vec();
                    self.note(&r);
                }
                Err(e) => return self.drop_device(cx, format!("koneksi terputus: {e}")),
            }
        }
        self.emit(cx);
    }

    /// A fresh read, the frame built from it with only the changed fields, then a read-back. A new light goes out as
    /// setLightMode too, as on the page: the settings frame alone only stores its number.
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let m = self.known()?;
        let (r, cur) = self.read_settings().map_err(|e| format!("baca setting gagal: {e}"))?;
        // 0 = keep a stored DPI the page could not set: a valid stand-in, only for the check
        let mut check = new.clone();
        check.dpi.iter_mut().filter(|d| **d == 0).for_each(|d| *d = DPI_MIN);
        check_settings(m.caps(), m.max_dpi, &check, &cur)?;
        let want = patch(m, &r, &new, !self.dongle)?;
        if want == base_write(&r) {
            self.show(cx, cur);
            return Ok(());
        }
        let light = (want[O_LIGHT] != r[O_LIGHT] && m.has("light_effect")).then(|| req_light(want[O_LIGHT]));
        for f in light.iter().chain([&want]) {
            // refused before anything is written: an error, not a dropped connection
            if !self.allowed(f) {
                return Err("setting ini tidak didukung mouse AJAZZ".into());
            }
        }
        for f in light.iter().chain([&want]) {
            if let Err(e) = self.send(f) {
                self.drop_device(cx, format!("koneksi terputus: {e}"));
                return Err(format!("tulis setting gagal: {e}"));
            }
            sleep(WRITE_PAUSE);
        }
        let (after, set) = self.read_settings().map_err(|e| format!("read-back gagal: {e}"))?;
        self.show(cx, set);
        self.emit(cx);
        if base_write(&after) == want { Ok(()) } else { Err("read-back tidak cocok dengan yang ditulis".into()) }
    }

    /// setMouseKeys on a fresh read, then a read-back; when that differs, the old table goes back.
    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        let m = self.known()?;
        let (settings, _) = self.read_settings().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = self.read_buttons().map_err(|e| format!("baca tombol gagal: {e}"))?;
        let want = patch_buttons(m, &cur, &new)?;
        let mut now = Some(cur);
        let mut res = Ok(());
        if want != cur {
            self.backup(&settings, &cur)?;
            match self.write_buttons(&cur, &want) {
                Ok(after) if after == want => now = Some(after),
                first => {
                    let back = self.write_buttons(&cur, &cur);
                    let why = first.as_ref().err().cloned().unwrap_or("read-back tidak cocok dengan yang ditulis".into());
                    res = Err(super::after_rollback(why, back.as_ref().is_ok_and(|b| *b == cur)));
                    now = back.ok().or(first.ok());
                }
            }
        }
        cx.update(|s| {
            if let Some(b) = &now {
                s.buttons = Some(shown_buttons(b));
            }
            s.error = None;
        });
        self.emit(cx);
        res
    }

    /// setMacro: the whole memory in chunks, then the commit; each frame waits for an answer at most 500 ms. A mouse that
    /// does answer gets a lost frame again (`protocol::send_macro`). Nothing can be read back; a settings read after it
    /// shows the mouse still listens.
    fn upload_macro(&mut self, cx: &Ctx, slots: &[Option<Macro>], _keep: &[u8]) -> Result<(), String> {
        self.known()?;
        let slots: Vec<_> = slots.iter().map(|m| m.as_ref().map(|m| m.events.clone()).unwrap_or_default()).collect();
        let frames = noir::req_macros(&noir::macro_pool(&slots)?);
        self.read_settings().map_err(|e| format!("baca setting gagal: {e}"))?;
        let sent = protocol::send_macro(&frames, false, |f, _| {
            if let Err(e) = self.send(f) {
                self.drop_device(cx, format!("koneksi terputus: {e}"));
                return Err(format!("upload macro: {e}"));
            }
            Ok(self.reply(f[1]).is_ok())
        });
        let r = self.read_settings();
        self.emit(cx);
        sent?;
        r.map(|_| ()).map_err(|e| format!("macro mungkin belum tersimpan, simpan lagi: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings of a real AJ199 Max (aj199-max-carbon-fiber-linux): light 9, 1000 Hz, 6 stages, stage 2,
    /// 400/550/1200/1600/2400/3200, LOD 1, sensor 0x31, debounce 3, sleep 3.
    fn reply() -> Frame {
        let mut r = noir::frame(&[
            0xAA, 0x0E, 0xA5, 0x26, 0x2E, 1, 1, 1, 0, 9, 4, 6, 2, 0x90, 1, 0x26, 2, 0xB0, 4, 0x40, 6, 0x60, 9, 0x80, 0x0C,
        ]);
        (r[O_LOD], r[O_SENSOR], r[O_DEBOUNCE], r[O_SLEEP]) = (1, 0x31, 3, 3);
        r
    }

    pub struct Sim {
        settings: Frame,
        buttons: Records,
        pub reply: Option<Frame>,
        pub dir: std::path::PathBuf,
        id: &'static str,
        writes: Vec<Frame>,
        /// The next button write is stored wrong.
        garble: bool,
        /// Settings writes are ignored.
        stuck: bool,
    }

    impl Sim {
        pub fn take(&mut self, f: &Frame) {
            self.reply = None;
            if [WR_SET, WR_BTN, LIGHT, MACRO_WR, MACRO_COMMIT].contains(&f[1]) {
                self.writes.push(*f);
            }
            match f[1] {
                MODEL => {
                    let mut r = noir::frame(&[0xAA, MODEL]);
                    r[8] = !self.id.is_empty() as u8;
                    r[9..9 + self.id.len()].copy_from_slice(self.id.as_bytes());
                    self.reply = Some(r);
                }
                noir::RD_SET => self.reply = Some(self.settings),
                RD_BTN => {
                    let mut r = noir::frame(&[0xAA, RD_BTN, 0xA5, 0x0B, 0x20]);
                    r[8..32].copy_from_slice(self.buttons.as_flattened());
                    self.reply = Some(r);
                }
                noir::BATTERY => self.reply = Some(noir::frame(&[0xAA, noir::BATTERY, 0xA5, 0, 0x2E, 1, 1, 1, 77, 0])),
                WR_SET if !self.stuck => self.settings[9..56].copy_from_slice(&f[9..56]),
                WR_BTN => {
                    self.buttons = std::array::from_fn(|i| noir::record(f, i));
                    if std::mem::take(&mut self.garble) {
                        self.buttons[2] = [1, 2, 3, 4];
                    }
                }
                MACRO_WR | MACRO_COMMIT => {
                    self.reply = Some(*f);
                    self.reply.as_mut().unwrap()[0] = 0xAA;
                }
                _ => {}
            }
        }
    }

    fn sim(model: usize) -> (AjazzYjx, Ctx) {
        static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("wisp-ajazz-{}-{n}", std::process::id()));
        let s = Sim { settings: reply(), buttons: noir::STOCK, reply: None, dir, id: MODELS[model].id, writes: vec![], garble: false, stuck: false };
        let mut d = AjazzYjx { dongle: true, sim: Some(s), ..Default::default() };
        d.model = Some(d.identify().unwrap());
        let cx = Ctx { shared: Default::default(), on_event: Box::new(|_, _| {}) };
        d.read_all(&cx);
        (d, cx)
    }

    fn sent(d: &mut AjazzYjx) -> Vec<Frame> {
        std::mem::take(&mut d.sim.as_mut().unwrap().writes)
    }

    #[test]
    fn model_table() {
        assert_eq!(MODELS.iter().map(|m| m.name).collect::<Vec<_>>(), NAMES);
        for m in &MODELS {
            assert!(m.id.len() == 14 && m.max_dpi <= m.caps().dpi_max, "{}", m.name);
        }
        for (name, c) in model_caps() {
            assert!(c.id == CAPS.id && !std::ptr::eq(c, &CAPS), "{name}");
        }
        assert!(is_ajazz("AJAZZ 2.4G") && is_ajazz("AJ139 V2 GT") && !is_ajazz("USB Receiver") && !is_ajazz("NOIR E1"));
    }

    #[test]
    fn unknown_or_sleeping_mouse_is_not_controlled() {
        let (mut d, _) = sim(0);
        for (id, want) in [("", "tidur"), ("20990101000000", "20990101000000")] {
            d.model = None;
            d.sim.as_mut().unwrap().id = id;
            assert!(d.identify().err().unwrap().contains(want));
            assert!(d.send(&base_write(&reply())).is_err() && d.send(&req_light(1)).is_err());
        }
        assert!(sent(&mut d).is_empty());
    }

    #[test]
    fn reads_the_real_reply() {
        let (_, cx) = sim(0);
        let st = cx.state();
        let s = st.settings.unwrap();
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms, s.scroll_reversed), (4, 6, 2, 3, false));
        assert_eq!(s.dpi[..6], [400, 550, 1200, 1600, 2400, 3200]);
        let x: Vec<_> = s.extras.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(
            x,
            [("angle_snap", 1), ("light_effect", 9), ("lod", 1), ("motion_sync", 1), ("performance", 0), ("ripple", 1), ("sleep", 3)]
        );
        assert_eq!(st.battery.unwrap().percent, Some(77));
        assert_eq!((st.firmware.unwrap().max_dpi, st.limits.unwrap().remappable), (32000, Some(vec![1, 2, 3, 4])));
        let mut asleep = reply();
        asleep[O_DPI..O_DPI + 3].fill(0);
        assert!(noir::check_reply(&asleep).is_err());
    }

    #[test]
    fn writes_only_what_changed() {
        let (mut d, cx) = sim(0);
        d.sim.as_mut().unwrap().settings[54..56].copy_from_slice(&[0x12, 0x34]);
        d.sim.as_mut().unwrap().settings[O_SENSOR] = 0xB1;
        let mut s = d.fresh_settings(&cx).unwrap().unwrap();
        d.apply_settings(&cx, s.clone()).unwrap();
        assert!(sent(&mut d).is_empty(), "nothing changed, nothing written");
        (s.dpi[1], s.rate_idx, s.debounce_ms, s.scroll_reversed) = (32000, 1, 20, true);
        for (k, v) in [("ripple", 0), ("lod", 2), ("sleep", 0), ("performance", 1)] {
            s.extras.insert(k.into(), v);
        }
        d.apply_settings(&cx, s.clone()).unwrap();
        let w = sent(&mut d);
        assert_eq!(w.len(), 1);
        assert_eq!(w[0][..13], [0x55, 0x0F, 0xAE, 0x0A, 0x30, 1, 1, 1, 0, 9, 1, 6, 2]);
        assert_eq!((noir::dpi_at(&w[0], 1), noir::dpi_at(&w[0], 0)), (32000, 400));
        assert_eq!(w[0][48..56], [1, 2, 0xA1, 20, 0, 1, 0x12, 0x34]);
        assert_eq!(cx.state().settings, Some(s.clone()));
        // a new light: setLightMode, then the settings with its number
        s.extras.insert("light_effect".into(), 3);
        d.apply_settings(&cx, s.clone()).unwrap();
        let w = sent(&mut d);
        assert_eq!((w.len(), w[0], w[1][O_LIGHT]), (2, noir::frame(&[0x55, 0x21, 0, 0, 3, 0, 0, 0, 0, 0, 3]), 3));
        // refused before anything is sent
        let edits: [fn(&mut Settings); 6] = [|s| s.dpi[0] = 32050, |s| s.dpi[0] = 425, |s| s.debounce_ms = 21, |s| s.rate_idx = 5, |s| s.dpi_count = 5, |s| s.active_stage = 7];
        for f in edits {
            let mut bad = s.clone();
            f(&mut bad);
            assert!(d.apply_settings(&cx, bad).is_err());
        }
        assert!(sent(&mut d).is_empty());
        d.sim.as_mut().unwrap().stuck = true;
        s.dpi[0] = 800;
        assert!(d.apply_settings(&cx, s).unwrap_err().contains("read-back"));
        assert_eq!(cx.state().settings.unwrap().dpi[0], 400);
    }

    #[test]
    fn stored_values_without_a_choice_are_kept() {
        let (mut d, cx) = sim(0);
        let r = &mut d.sim.as_mut().unwrap().settings;
        (r[O_SLEEP], r[O_LOD]) = (7, 3);
        r[O_DPI..O_DPI + 2].copy_from_slice(&425u16.to_le_bytes());
        let mut s = d.fresh_settings(&cx).unwrap().unwrap();
        assert!(s.dpi[0] == 0 && !s.extras.contains_key("sleep") && !s.extras.contains_key("lod"));
        s.active_stage = 1;
        d.apply_settings(&cx, s).unwrap();
        let w = sent(&mut d)[0];
        assert_eq!((noir::dpi_at(&w, 0), w[O_SLEEP], w[O_LOD], w[O_STAGE]), (425, 7, 3, 1));
    }

    #[test]
    fn a_model_gets_only_its_own_settings() {
        // AJ139 V2 MC: no debounce, LOD, eSports mode or light, but its DPI button can change
        let (mut d, cx) = sim(3);
        let s = cx.state().settings.unwrap();
        assert_eq!(s.extras.keys().collect::<Vec<_>>(), ["angle_snap", "motion_sync", "ripple", "sleep"]);
        assert_eq!(cx.state().limits.unwrap().remappable, None);
        let edits: [fn(&mut Settings); 3] = [|s| s.debounce_ms = 5, |s| s.extras = [("lod".to_string(), 2)].into(), |s| s.dpi[0] = 24050];
        for f in edits {
            let mut bad = s.clone();
            f(&mut bad);
            assert!(d.apply_settings(&cx, bad).is_err());
        }
        assert!(d.send(&req_light(1)).is_err() && sent(&mut d).is_empty());
        for k in [O_LIGHT, O_LOD, O_DEBOUNCE, O_HIGH, 30, 54, 55, 60] {
            let mut f = base_write(&reply());
            f[k] ^= 1;
            assert!(d.send(&f).is_err(), "{k}");
        }
        let mut b = cx.state().buttons.unwrap();
        b[5] = [0xF0, 1, 1, 0];
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(cx.state().buttons, Some(b));
        let _ = std::fs::remove_dir_all(&d.sim.as_ref().unwrap().dir);
    }

    #[test]
    fn polling_is_fixed_on_the_cable() {
        let (mut d, cx) = sim(0);
        d.dongle = false;
        let mut s = d.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!(cx.state().limits.unwrap().rates_hz, Some(vec![1000]));
        s.rate_idx = 1;
        assert!(d.apply_settings(&cx, s).unwrap_err().contains("2.4 GHz"));
        assert!(sent(&mut d).is_empty());
    }

    #[test]
    fn buttons_and_their_rollback() {
        let (mut d, cx) = sim(0);
        let mut b = cx.state().buttons.unwrap();
        assert_eq!(b, DEFAULT_BUTTONS);
        (b[1], b[2], b[3], b[4]) = ([0x70, 9, 3, MACRO_MODE_COUNT], [0; 4], [0x10, 3, 41, 0], [0x70, 0, 1, MACRO_MODE_TOGGLE]);
        d.apply_buttons(&cx, b).unwrap();
        let w = sent(&mut d);
        let mut want = noir::frame(&[
            0x55, 9, 0xA5, 0x22, 0x20, 0, 0, 0, 0x20, 1, 0, 0, 0x70, 9, 3, 0, 0x20, 0, 0, 0, 0x10, 3, 41, 0, 0x70, 0, 1, 4, 0x21, 0x55, 0, 0,
            0x21, 0x38, 1, 0, 0x21, 0x38, 0xFF, 0,
        ]);
        want[52..54].copy_from_slice(&[0x21, 0x61]);
        assert_eq!(w, [want]);
        assert_eq!(cx.state().buttons, Some(b));
        let dir = d.sim.as_ref().unwrap().dir.clone();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "the original is on disk");
        // stored wrong: the old table goes back
        d.sim.as_mut().unwrap().garble = true;
        let mut c = b;
        c[1] = [0x20, 2, 0, 0];
        assert!(d.apply_buttons(&cx, c).is_err());
        assert_eq!((sent(&mut d).len(), cx.state().buttons), (2, Some(b)));
        // left, the DPI button and unknown actions: never
        for (i, v) in [(0, [0x20, 2, 0, 0]), (5, [0; 4]), (1, [0x20, 3, 0, 0]), (1, [0x70, 10, 1, 0]), (1, [0x70, 1, 2, MACRO_MODE_HOLD])] {
            let mut x = b;
            x[i] = v;
            assert!(d.apply_buttons(&cx, x).is_err(), "{i} {v:02X?}");
        }
        assert!(sent(&mut d).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn button_codes_round_trip() {
        for a in &noir::ACTIONS {
            assert_eq!(decode_button(encode_button(a.code).unwrap()), a.code, "{}", a.label);
        }
        for (mode, wire) in MACRO_MODES {
            assert_eq!(encode_button([0x70, 2, 1, mode]), Some([0x70, 2, 1, wire]));
            assert_eq!(decode_button([0x70, 2, 1, wire]), [0x70, 2, 1, mode]);
        }
        assert_eq!(decode_button([0x21, 0xAA, 0, 0]), [RAW_BUTTON, 0x21, 0xAA, 0]);
    }

    #[test]
    fn macros_and_forbidden_frames() {
        use crate::protocol::{MacroEvent, MacroKind};
        let (mut d, cx) = sim(0);
        let e = |down, delay| MacroEvent { kind: MacroKind::Key, code: 4, down, delay };
        let pool = noir::macro_pool(&[vec![e(true, 300), e(false, 0)]]).unwrap();
        for f in noir::req_macros(&pool) {
            d.send(&f).unwrap();
        }
        let w = sent(&mut d);
        assert_eq!((w.len(), w[0][1], w[2][..8].to_vec()), (3, MACRO_WR, vec![0x55, 0x10, 0xA5, 0x22, 0, 0, 0, 5]));
        d.upload_macro(&cx, &[None], &[]).unwrap();
        sent(&mut d);
        // macro reset, a write without its read, and commands the page has only for updates or pairing
        for head in [&[6u8, 15, 4][..], &[0x55, 0x21, 0, 0, 3, 0, 0, 0, 0, 0, 10], &[0x55, 0x52, 1, 0, 0x1B], &[0x55, 0xF0], &[0x13, 0xE2]] {
            assert!(d.send(&noir::frame(head)).is_err(), "{head:02X?}");
        }
        d.last = None;
        assert!(d.send(&base_write(&reply())).is_err());
        assert!(sent(&mut d).is_empty());
    }

    /// Charged on the cable, back on the receiver, which gives an empty settings block until the mouse is linked, and a
    /// press of the DPI button before the settings were read (docs/driver-baru.md: every new driver has this test).
    #[test]
    fn back_from_the_cable() {
        use std::{cell::RefCell, rc::Rc};
        let s = Sim { settings: reply(), buttons: noir::STOCK, reply: None, dir: Default::default(), id: MODELS[0].id, writes: vec![], garble: false, stuck: false };
        let sim = Rc::new(RefCell::new(s));
        let plug = |vid| {
            let (sim, mut note) = (sim.clone(), noir::frame(&[0xAA, noir::NOTIFY]));
            (note[8], note[9], note[10]) = (0x10, 5, 4);
            let c = hid::Collection { page: noir::USAGE_PAGE, usage: noir::USAGE, in_len: 65, out_len: 65, feature_len: 0 };
            crate::replay::made(vid, PID, &[c], move |_, b| {
                let mut s = sim.borrow_mut();
                s.take(b[1..].try_into().unwrap());
                let empty = b[2] == noir::RD_SET && s.settings[O_DPI] == s.settings[O_DPI + 1];
                s.reply.into_iter().chain(empty.then_some(note)).map(|r| [&[0][..], &r].concat()).collect()
            })
        };
        let dpi = |b: &crate::device::Bench| b.state().settings.map(|s| s.dpi[0]);
        let mut b = crate::device::Bench::new();
        let cable = plug(noir::VID_CABLE);
        b.wait(3);
        assert_eq!((dpi(&b), b.state().mode.as_deref()), (Some(400), Some(noir::MODE_CABLE)));
        drop(cable);
        sim.borrow_mut().settings[O_DPI..O_DPI + 12].fill(0);
        let _receiver = plug(noir::VID_DONGLE);
        b.wait(3);
        b.skip(60); // the quick retries are over
        b.wait(12);
        assert_eq!(dpi(&b), None);
        let mut now = reply();
        now[O_DPI..O_DPI + 2].copy_from_slice(&1600u16.to_le_bytes());
        sim.borrow_mut().settings = now;
        b.wait(12);
        let st = b.state();
        assert_eq!((dpi(&b), st.mode.as_deref(), st.responding, st.error), (Some(1600), Some(noir::MODE_DONGLE), true, None));
        assert!(sim.borrow().writes.is_empty(), "only reads");
    }

    #[test]
    fn dpi_button_is_heard() {
        let (mut d, cx) = sim(0);
        let mut n = noir::frame(&[0xAA, noir::NOTIFY]);
        (n[8], n[9], n[10]) = (0x10, 5, 3);
        d.note(&n);
        d.emit(&cx);
        let s = cx.state().settings.unwrap();
        assert_eq!((s.active_stage, s.rate_idx, d.last), (5, 3, None));
    }
}
