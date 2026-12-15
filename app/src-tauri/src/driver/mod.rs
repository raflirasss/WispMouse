//! Driver layer: one file per mouse family, the generic HID worker (device.rs) talks to them through [`Driver`].
//!
//! Adding a mouse = one new file here, one line in [`all`], and its `Caps`. See docs/driver-baru.md.
//! Safety rule for every driver: it only sends frames it can prove (capture or official software code), checked by
//! its own whitelist right before each write.

pub mod spirit;
pub mod atlas3315;
pub mod compx;
pub mod compx_brands;
pub mod dell;
pub mod fantech;
pub mod icarus;
pub mod inno;
pub mod irisv2;
pub mod logitech;
pub mod noir;
pub mod razer;
pub mod spiritpro8k;
pub mod steelseries;
pub mod yjx;

use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::device::{Event, State};
use crate::protocol::{Battery, Button, Frame, Settings};

/// What a mouse can do. Sent to the window (`State.caps`) so it only shows controls the mouse has.
/// Settings use the shared model in protocol.rs; `Settings.rate_idx` is a 1-based index into `rates_hz`.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Caps {
    /// Stable id, e.g. "spirit".
    pub id: &'static str,
    /// Name shown while the exact model is not known yet.
    pub name: &'static str,
    /// Models this driver handles, for the "supported mice" list.
    pub models: &'static [&'static str],
    /// Tested on a real mouse (false = built from the official software only).
    pub verified: bool,
    /// Settings (DPI, polling, ...) can be read and written. False = detected only, so far.
    pub settings: bool,
    pub dpi_min: u16,
    /// Upper DPI limit when the firmware does not tell (State.firmware.max_dpi wins).
    pub dpi_max: u16,
    pub dpi_step: u16,
    /// Polling rates in Hz; empty = no polling control.
    pub rates_hz: &'static [u16],
    /// 0 = no debounce control.
    pub debounce_max: u8,
    /// The only debounce values the mouse takes (ascending); empty = any 0..=debounce_max.
    pub debounce_opts: &'static [u8],
    /// DPI steps that change with the range (e.g. 50 up to 10000, then 100); empty = dpi_min..dpi_max by dpi_step.
    /// When set, dpi_min/dpi_max are still the overall bounds.
    pub dpi_ranges: &'static [DpiRange],
    /// DPI stages the mouse really has (the window shows at most 6 for now).
    pub max_stages: u8,
    pub scroll_reverse: bool,
    pub buttons: bool,
    pub macros: bool,
    pub onboard_autoclick: bool,
    pub battery: bool,
    /// Mouse-specific settings (LOD, motion sync, ...); empty = none.
    pub extras: &'static [Extra],
    /// "Reset to factory settings" with proven setting writes.
    pub reset: bool,
    /// Short name of the official app, for the "official app is open" text in the window ("SPIRIT").
    pub official_app: Option<&'static str>,
    /// Same message for Rust (tray, errors); must be a key of i18n.rs.
    #[serde(skip)]
    pub official_msg: &'static str,
    /// Process name of the official app: while it runs we stay off the device.
    #[serde(skip)]
    pub official_exe: Option<&'static str>,
    /// (VID, PID) of the mouse/receiver, for stats (Raw Input) to recognise it.
    #[serde(skip)]
    pub usb_ids: &'static [(u16, u16)],
}

/// One DPI range with its own step: valid values are min, min+step, ... up to max.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
pub struct DpiRange {
    pub min: u16,
    pub max: u16,
    pub step: u16,
}

impl DpiRange {
    pub fn contains(&self, v: u16) -> bool {
        v >= self.min && v <= self.max && (v - self.min) % self.step.max(1) == 0
    }
}

/// DPI `v` is a value the mouse takes, given its ranges (or dpi_min/step) and the model's upper limit.
pub fn dpi_valid(c: &Caps, ranges: &[DpiRange], max_dpi: u16, v: u16) -> bool {
    if v < c.dpi_min || v > max_dpi {
        return false;
    }
    if ranges.is_empty() {
        v % c.dpi_step.max(1) == 0
    } else {
        ranges.iter().any(|r| r.contains(v))
    }
}

/// What the open mouse takes right now, when it differs from its static caps (model inside a family, cable vs
/// dongle, values read from the mouse). Sent to the window in `State.limits`; None in a field = use caps.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Limits {
    pub rates_hz: Option<Vec<u16>>,
    pub dpi_ranges: Option<Vec<DpiRange>>,
    pub debounce_opts: Option<Vec<u8>>,
}

/// One mouse-specific setting shown in the "Sensor" panel, stored in `Settings.extras[key]`.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Extra {
    pub key: &'static str,
    /// Indonesian label (the window translates it).
    pub label: &'static str,
    /// (wire value, label) choices; a toggle is [(0, "Mati"), (1, "Nyala")].
    pub options: &'static [(u16, &'static str)],
}

pub const TOGGLE: &[(u16, &str)] = &[(0, "Mati"), (1, "Nyala")];

/// Shared state + event sink the worker hands to the active driver.
pub struct Ctx {
    pub shared: Arc<Mutex<State>>,
    pub on_event: Box<dyn Fn(&State, Event) + Send>,
}

impl Ctx {
    pub fn state(&self) -> State {
        self.shared.lock().unwrap().clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut State)) {
        self.update_event(f, Event::Changed);
    }

    pub fn update_event(&self, f: impl FnOnce(&mut State), ev: Event) {
        let snap = {
            let mut s = self.shared.lock().unwrap();
            f(&mut s);
            s.clone()
        };
        (self.on_event)(&snap, ev);
    }

    pub fn emit(&self, ev: Event) {
        let snap = self.state();
        (self.on_event)(&snap, ev);
    }
}

pub enum Connect {
    Ok,
    /// None of this driver's interfaces is plugged in.
    Absent,
    /// Present but could not be opened or did not answer (driver already put the reason in State.error).
    Failed,
}

/// One mouse family. All methods run on the HID worker thread. The worker does the timing, the official-app
/// check and the command queue; the driver owns its HID handles and its quirks.
pub trait Driver: Send {
    fn caps(&self) -> &'static Caps;
    /// Open the mouse if one of its interfaces is present; sets connected/mode/cable in State.
    fn connect(&mut self, cx: &Ctx) -> Connect;
    fn is_open(&self) -> bool;
    fn release(&mut self);
    /// Called every few seconds while open: true when an interface was plugged in or pulled out (reconnect).
    fn plug_changed(&mut self) -> bool;
    /// Firmware, battery, settings, buttons into State.
    fn read_all(&mut self, cx: &Ctx);
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery>;
    /// Called on the battery tick while the mouse answers: ask for the model again if it was not known.
    fn refresh_model(&mut self, _cx: &Ctx) {}
    /// Read the settings again right before a one-field change (tray stage/polling, battery saver). Drivers that
    /// do not hear the mouse's DPI button return what the mouse has now (and put it in State). Ok(None) = State is
    /// current, use it; Err = the re-read was not answered, so the change is dropped (State may be stale and would
    /// write back a stage the user did not pick).
    fn fresh_settings(&mut self, _cx: &Ctx) -> Result<Option<Settings>, String> {
        Ok(None)
    }
    /// Handle what the mouse sent on its own (DPI button, battery events).
    fn pump(&mut self, cx: &Ctx);
    /// Write settings and read them back into State. Err when not supported or not proven.
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String>;
    fn apply_buttons(&mut self, _cx: &Ctx, _new: [Button; 8]) -> Result<(), String> {
        Err("Mouse ini belum mendukung atur tombol.".into())
    }
    fn upload_macro(&mut self, _cx: &Ctx, _frames: &[Frame]) -> Result<(), String> {
        Err("Mouse ini belum mendukung macro.".into())
    }
}

/// Checks `new` against the mouse's caps before anything is sent: DPI range/step, stage, rate index, debounce,
/// and every extra value must be one of its listed options. `max_dpi` is the model's limit (firmware or caps).
/// Drivers call this first in `apply_settings` (and may check more themselves).
pub fn check_settings(c: &Caps, max_dpi: u16, new: &Settings, cur: &Settings) -> Result<(), String> {
    if new.dpi_count != cur.dpi_count {
        return Err("jumlah stage DPI tidak boleh diubah".into());
    }
    if new.active_stage < 1 || new.active_stage > new.dpi_count {
        return Err(format!("stage aktif harus 1..{}", new.dpi_count));
    }
    for (i, d) in new.dpi.iter().take(new.dpi_count as usize).enumerate() {
        if !dpi_valid(c, c.dpi_ranges, max_dpi, *d) {
            return Err(if c.dpi_ranges.is_empty() {
                format!("DPI stage {} harus {}..{} kelipatan {}", i + 1, c.dpi_min, max_dpi, c.dpi_step)
            } else {
                format!("DPI {d} tidak didukung mouse ini")
            });
        }
    }
    if !c.rates_hz.is_empty() && !(1..=c.rates_hz.len() as u8).contains(&new.rate_idx) {
        return Err("polling rate tidak valid".into());
    }
    if new.debounce_ms > c.debounce_max && new.debounce_ms != cur.debounce_ms {
        return Err(format!("debounce maksimal {} ms", c.debounce_max));
    }
    if !c.debounce_opts.is_empty() && new.debounce_ms != cur.debounce_ms && !c.debounce_opts.contains(&new.debounce_ms) {
        return Err(format!("debounce harus salah satu dari {:?} ms", c.debounce_opts));
    }
    for (k, v) in &new.extras {
        let Some(x) = c.extras.iter().find(|x| x.key == k) else { return Err(format!("setting {k} tidak dikenal")) };
        if !x.options.iter().any(|(w, _)| w == v) {
            return Err(format!("nilai {v} tidak valid untuk {}", x.label));
        }
    }
    Ok(())
}

/// Every driver, tried in this order when looking for a mouse.
pub fn all() -> Vec<Box<dyn Driver>> {
    vec![
        // Noir E1/S1 claim only interfaces named "NOIR E1"/"NOIR S1"; before Spirit, which takes every other name on A8A4/A8A5
        Box::new(noir::NoirYjx::default()),
        Box::new(spirit::Spirit::default()),
        Box::new(compx::Compx::new(&compx::SPIRIT_PRO)),
        Box::new(compx::Compx::new(&compx::IRIS)),
        Box::new(compx::Compx::new(&compx::AERO)),
        Box::new(compx_brands::CompxBrand::new(&compx_brands::ATK_3395)),
        Box::new(compx_brands::CompxBrand::new(&compx_brands::ATK_3950)),
        Box::new(compx_brands::CompxBrand::new(&compx_brands::ATK_26K)),
        Box::new(compx_brands::CompxBrand::new(&compx_brands::ATK_3950U)),
        Box::new(fantech::Fantech::new(&fantech::FANTECH_3395)),
        Box::new(fantech::Fantech::new(&fantech::FANTECH_3311)),
        Box::new(fantech::Fantech::new(&fantech::FANTECH_3325)),
        // Noir M1 Nex / M1 Lite: same app and 3554:F500/F501 ids as the Fantech groups, claimed only on their CID/MID
        Box::new(fantech::Fantech::new(&fantech::NOIR_M1NEX)),
        Box::new(fantech::Fantech::new(&fantech::NOIR_M1LITE)),
        Box::new(inno::Inno::default()),
        Box::new(yjx::Yjx::new(&yjx::NOVA)),
        Box::new(yjx::Yjx::new(&yjx::ATLAS)),
        Box::new(atlas3315::Atlas3315::default()),
        Box::new(icarus::Icarus::default()),
        Box::new(spiritpro8k::SpiritPro8k::new(&spiritpro8k::SPIRIT_PRO_8K)),
        Box::new(spiritpro8k::SpiritPro8k::new(&spiritpro8k::SPIRIT_PRO_8K_V2)),
        Box::new(irisv2::IrisV2::default()),
        Box::new(logitech::Logitech::default()),
        Box::new(razer::Razer::new(&razer::PROVEN)),
        Box::new(steelseries::SteelSeries::new(&steelseries::PRIME)),
        Box::new(steelseries::SteelSeries::new(&steelseries::AEROX3_GEN2)),
        Box::new(dell::Dell::new(dell::Model::Ms900)),
        Box::new(dell::Dell::new(dell::Model::Receiver)),
        Box::new(steelseries::SteelSeries::new(&steelseries::WIRELESS)),
        Box::new(steelseries::SteelSeries::new(&steelseries::OTHER)),
        // detected-only drivers last: they connect without sending anything and would hide a mouse we can set
        Box::new(razer::Razer::new(&razer::OTHER)),
        Box::new(inno::InnoX2::default()),
        Box::new(noir::NoirDetected::default()),
    ]
}

/// Caps of every driver (supported-mice list, stats, official-app check).
pub fn caps_all() -> Vec<&'static Caps> {
    all().iter().map(|d| d.caps()).collect()
}

/// A Raw Input / SetupDi device name (upper-case) belongs to a supported mouse.
pub fn is_supported_device_name(upper: &str) -> bool {
    caps_all().iter().any(|c| c.usb_ids.iter().any(|(v, p)| upper.contains(&format!("VID_{v:04X}&PID_{p:04X}"))))
}

/// One row of the "supported mice" list shown before a mouse is connected.
#[derive(Serialize, Clone, Debug)]
pub struct Supported {
    pub name: &'static str,
    pub driver: &'static str,
    pub verified: bool,
    /// Settings can be changed (false = detected only).
    pub settings: bool,
}

pub fn supported() -> Vec<Supported> {
    caps_all()
        .into_iter()
        .flat_map(|c| c.models.iter().map(move |m| Supported { name: m, driver: c.id, verified: c.verified, settings: c.settings }))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plausible Settings for the window preview of `c`: DPI stages inside its range and step, 1000 Hz (or its
    /// fastest rate), debounce within limits and the first option of every extra. None when the mouse has no settings.
    fn sample_settings(c: &Caps) -> Option<crate::protocol::Settings> {
        if !c.settings {
            return None;
        }
        let mut s = crate::protocol::DEFAULT_SETTINGS;
        // as many stages as the mouse has (the window shows up to 6)
        let stages = c.max_stages.clamp(1, s.dpi.len() as u8);
        s.dpi_count = stages;
        s.active_stage = s.active_stage.min(stages);
        for d in s.dpi.iter_mut() {
            let v = (*d).clamp(c.dpi_min, c.dpi_max.max(c.dpi_min));
            // the nearest valid value at or below v
            *d = (c.dpi_min..=v).rev().find(|&x| dpi_valid(c, c.dpi_ranges, c.dpi_max, x)).unwrap_or(c.dpi_min);
        }
        if !c.rates_hz.is_empty() {
            s.rate_idx = c.rates_hz.iter().position(|&r| r == 1000).unwrap_or(c.rates_hz.len() - 1) as u8 + 1;
        }
        s.debounce_ms = s.debounce_ms.min(c.debounce_max);
        if let Some(&d) = c.debounce_opts.iter().rev().find(|&&d| d <= s.debounce_ms).or(c.debounce_opts.first()) {
            s.debounce_ms = d;
        }
        s.extras = c.extras.iter().filter_map(|x| x.options.first().map(|(v, _)| (x.key.to_string(), *v))).collect();
        Some(s)
    }

    /// Writes app/src/mock-caps.json for the window preview (`?mouse=<id>`), so the mock always matches Rust.
    /// Run: cargo test export_mock_caps -- --ignored
    #[test]
    #[ignore]
    fn export_mock_caps() {
        let rows: Vec<_> = caps_all()
            .into_iter()
            .map(|c| {
                let s = sample_settings(c);
                if let Some(s) = &s {
                    check_settings(c, c.dpi_max, s, s).unwrap_or_else(|e| panic!("{}: {e}", c.id));
                }
                serde_json::json!({ "caps": c, "sample_settings": s })
            })
            .collect();
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../src/mock-caps.json");
        std::fs::write(path, serde_json::to_string_pretty(&rows).unwrap() + "\n").unwrap();
    }

    #[test]
    fn samples_pass_their_own_caps() {
        for c in caps_all() {
            if let Some(s) = sample_settings(c) {
                check_settings(c, c.dpi_max, &s, &s).unwrap_or_else(|e| panic!("{}: {e}", c.id));
            }
        }
    }

    #[test]
    fn spirit_is_recognised() {
        assert!(is_supported_device_name(r"\\?\HID#VID_A8A5&PID_2255&MI_00#7&1"));
        assert!(is_supported_device_name(r"\\?\HID#VID_A8A4&PID_2255&MI_00#7&1"));
        assert!(!is_supported_device_name(r"\\?\HID#VID_046D&PID_C077&MI_00#7&1"));
        // Logitech Unifying receiver (driver::logitech)
        assert!(is_supported_device_name(r"\\?\HID#VID_046D&PID_C52B&MI_00#7&1"));
        assert!(supported().iter().any(|s| s.name == "Spirit 3315" && s.verified));
        // Spirit Pro: built from the official software only, so not verified yet
        assert!(is_supported_device_name(r"\\?\HID#VID_3554&PID_F5D5&MI_01#8&2"));
        assert!(supported().iter().any(|s| s.driver == "spirit-pro" && !s.verified));
        // IRIS / AERO share the Spirit Pro's protocol (official Hub drivers)
        assert!(is_supported_device_name(r"\\?\HID#VID_3554&PID_F53C&MI_01#8&2"));
        assert!(is_supported_device_name(r"\\?\HID#VID_3554&PID_FB36&MI_01#8&2"));
        // ATK / VXE Compx mice (driver::compx_brands), e.g. VXE R1 PRO
        assert!(is_supported_device_name(r"\\?\HID#VID_3554&PID_F58C&MI_01#8&2"));
        // Inno X1 (driver::inno), both PIDs of its official Cfg.ini; Inno X2 cable (detected only)
        assert!(is_supported_device_name(r"\\?\HID#VID_25A7&PID_FA7B&MI_01#8&2"));
        assert!(is_supported_device_name(r"\\?\HID#VID_25A7&PID_FA7C&MI_01#8&2"));
        assert!(is_supported_device_name(r"\\?\HID#VID_1D57&PID_FA61&MI_00#8&2"));
        // ONI X1 cable, GX770 (driver::inno, detected only)
        assert!(is_supported_device_name(r"\\?\HID#VID_088D&PID_062E&MI_00#8&2"));
        assert!(is_supported_device_name(r"\\?\HID#VID_2EA8&PID_2203&MI_00#8&2"));
        // Noir M2 Pro cable (driver::noir, detected only)
        assert!(is_supported_device_name(r"\\?\HID#VID_2023&PID_F036&MI_02#8&2"));
        // Razer DeathAdder V4 Pro cable / dongle; the HyperPolling dongle is left out (driver::razer)
        assert!(is_supported_device_name(r"\\?\HID#VID_1532&PID_00BE&MI_00#7&1"));
        assert!(is_supported_device_name(r"\\?\HID#VID_1532&PID_00BF&MI_00#7&1"));
        assert!(!is_supported_device_name(r"\\?\HID#VID_1532&PID_00B3&MI_00#7&1"));
        // SteelSeries Prime (cable) and Aerox 3 Wireless Gen 2 dongle (driver::steelseries)
        assert!(is_supported_device_name(r"\\?\HID#VID_1038&PID_182E&MI_00#7&1"));
        assert!(is_supported_device_name(r"\\?\HID#VID_1038&PID_1890&MI_00#7&1"));
    }
}
