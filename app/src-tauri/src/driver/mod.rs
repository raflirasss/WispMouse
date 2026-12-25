//! Driver layer: one file per mouse family, the generic HID worker (device.rs) talks to them through [`Driver`].
//!
//! Adding a mouse = one new file here, one line in [`all`], and its `Caps`. See docs/driver-baru.md.
//! Safety rule for every driver: it only sends frames it can prove (capture or official software code), checked by
//! its own whitelist right before each write.

pub mod spirit;
pub mod privacy;
pub mod atlas3315;
pub mod atlas_keys;
pub mod bitmouse;
pub mod compx;
pub mod compx_brands;
pub mod compx_keys;
pub mod corsair;
pub mod dell;
pub mod fantech;
pub mod icarus;
pub mod icarus_keys;
pub mod inno;
pub mod inno_keys;
pub mod irisv2;
pub mod irisv2_keys;
pub mod logitech;
pub mod noir;
pub mod razer;
pub mod razer_keys;
pub mod razer_om;
pub mod rexus;
pub mod spiritpro8k;
pub mod spiritpro8k_keys;
pub mod steelseries;
pub mod steelseries_rival700;
pub mod vortex_ignix2;
pub mod vortex_ignix2_keys;
pub mod vortex_x3pro;
pub mod vortex_xtreme;
pub mod yjx;
pub mod yjx_keys;
pub mod budget;
pub mod holtek;
pub mod sinowealth;
pub mod jm03;
pub mod dareu;
pub mod motospeed;
pub mod redgear;
pub mod a4tech;
pub mod aula590;
pub mod xctech;
pub mod delux;
pub mod bytech;
pub mod amkette;
pub mod asus;
pub mod coolermaster;
pub mod coolermaster_mm712;
pub mod hyperx;
pub mod hyperx_universal;
pub mod microsoft;
pub mod roccat;
pub mod roccat_kone_xp;
pub mod thermaltake;
pub mod moddo;
pub mod eightbitdo;
pub mod incott;
pub mod vaxee;
pub mod hecate;
pub mod gwolves_xvi;
pub mod wlmouse_4k;
pub mod wlmouse_v2;
pub mod gwolves_hs;
pub mod ninjutso;
pub mod wallhack;
pub mod orbital;
pub mod redragon_m933;
pub mod attackshark_v2air;
pub mod gearhub;
pub mod aj200p;
pub mod angrymiao;
pub mod keychron;
pub mod keychron_hs;
pub mod keychron_nape;
pub mod angrymiao_am35;
pub mod ajazz_nj;
pub mod ajazz_yjx;
pub mod rapoo_vt9;
pub mod rawm;
pub mod darmoshark;
pub mod huawei;
pub mod xiaomi;
pub mod rapoo;
pub mod endgame_op1;
pub mod endgame_ot;
pub mod endgame_we;
pub mod finalmouse;
pub mod hitscan;
pub mod zaunkoenig;
pub mod mchose;
pub mod compx_om;
pub mod xvi;
pub mod instant;
pub mod pulsar;
pub mod glorious_model_i;
pub mod glorious_sinowealth;
pub mod glorious_classic;
pub mod glorious_core2;
pub mod glorious_o2;

use std::sync::{Arc, Mutex};

use serde::Serialize;

use crate::device::{Event, State};
use crate::prefs::Macro;
use crate::protocol::{Battery, Button, Light, Settings};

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
    /// Lighting, button choices, macros and profiles the mouse stores itself.
    #[serde(flatten)]
    pub onboard: Onboard,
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

/// What the mouse keeps on board besides its settings; `NO_ONBOARD` for a mouse where none of it is proven.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Onboard {
    /// DPI light (`State.light`, command apply_light); None = no control.
    pub lighting: Option<Lighting>,
    /// Button slots that can be remapped.
    pub remappable: &'static [usize],
    /// Every action the mouse takes; empty = the window's own list (Spirit).
    pub button_actions: &'static [ButtonAction],
    /// User macro slots, events per macro, ms per event, and the play modes / repeat count of a macro button.
    pub macro_slots: u8,
    pub macro_min_events: u8,
    pub macro_max_events: u8,
    pub macro_max_delay: u16,
    pub macro_modes: &'static [u8],
    pub macro_max_count: u8,
    /// Saving macros replaces the whole macro memory, so a slot that is not saved becomes empty.
    pub macro_whole_pool: bool,
    /// The macros in the mouse can be read (kept, compared, put back). False = saving over them needs the user's
    /// consent first, per slot (all slots with `macro_whole_pool`), see `prefs::Prefs::macro_slots_ok`.
    pub macro_readable: bool,
    /// Keys held at the same time inside a macro; 0 = no limit.
    pub macro_max_held: u8,
    /// Macros take keyboard keys only, no mouse buttons.
    pub macro_keys_only: bool,
    /// (total, per macro, per event) when all macros on buttons share a small memory:
    /// the sum of `per macro + events * per event` stays within `total`.
    pub macro_budget: Option<(u16, u16, u16)>,
    /// A saved macro goes into the mouse only once a button plays it.
    pub macro_needs_button: bool,
    /// A button only plays the macro in the slot with its own number (button slot 3 = macro slot 3).
    pub macro_slot_is_button: bool,
    /// The play mode is kept with the macro: every button on that slot plays it the same way.
    pub macro_one_mode: bool,
    /// Settings written here are, or may be, gone once the mouse is switched off.
    pub settings_volatile: bool,
    /// Buttons that can play a macro at the same time; 0 = no limit.
    pub macro_max_buttons: u8,
    /// Names of the 8 button slots when they differ from the usual ones; "" = this mouse has no such button.
    pub button_labels: &'static [&'static str],
    /// The wheel slots (6, 7) take no DPI action and cannot be disabled.
    pub wheel_limited: bool,
    /// The wheel slots take no macro that repeats while held.
    pub wheel_no_hold: bool,
    /// Keys in a keyboard shortcut, modifiers included; 0 = no limit.
    pub combo_max_keys: u8,
    /// Buttons take no keyboard key directly.
    pub no_key_combos: bool,
    /// The user can change the number of DPI stages, 1..=`max_stages` (`Settings.dpi_count`).
    pub stages_editable: bool,
    /// Onboard profiles (`State.profile`, command set_profile); 0 = none.
    pub profiles: u8,
    /// A profile holds only the buttons; DPI and the other settings are the same in every profile.
    pub profiles_buttons_only: bool,
    /// Switching may write over the settings of the profile switched to, which cannot be read before: only with the
    /// user's consent, never on its own.
    pub profile_may_overwrite: bool,
    /// Button choices live on the PC, not in the mouse: they work only while Wispmouse runs (Dell MS900).
    pub buttons_on_pc: bool,
    /// The mouse has a command that stores the current settings in its flash (`Driver::save_to_mouse`), offered only
    /// as its own button ("Simpan permanen di mouse").
    pub save_permanent: bool,
    /// DPI is shown but never written (a model whose sensor, and so its DPI encoding, is not known): the window
    /// disables the DPI inputs, and presets keep the mouse's own DPI.
    pub dpi_readonly: bool,
    /// The DPI stages (values, count, default, shift) live in the mouse's stored profile: the window lets them be edited
    /// although `dpi_readonly`, and only "Simpan permanen di mouse" writes them (`save_to_mouse` with the edit). Apply,
    /// presets and app rules never do. Set together with `save_permanent` and `dpi_readonly`.
    pub stages_on_save: bool,
    /// Buttons, their G-Shift layer, macros and the profile name live in the stored profile (`State.stored`): the window
    /// edits them and only "Simpan permanen di mouse" writes them (`save_to_mouse` with a `Draft`). Apply, presets and
    /// app rules never do. Set together with `save_permanent`.
    pub buttons_on_save: bool,
    /// The polling rate lives in the stored profile as well and follows the rule of `stages_on_save`, with which it is set.
    pub rate_on_save: bool,
    /// The lights live in the stored profile: only the save button of the light tab writes them (`save_to_mouse` with
    /// `Draft::light`). Apply, presets, undo and app rules never do. Set together with `buttons_on_save`.
    pub light_on_save: bool,
    /// Name of each colour of a light without a colour per stage; empty = "Warna 1", "Warna 2".
    pub light_names: &'static [&'static str],
    /// Width and height in pixels of the black and white screen on the mouse, whose picture can be changed
    /// (`Driver::set_screen`); None = no such screen.
    pub screen: Option<(u16, u16)>,
    /// Not every profile in use can be told (`State.profile` None): `save_to_mouse` then writes the first one.
    pub save_unknown_to_first: bool,
    /// Every setting is shown but none is ever written: `Driver::apply_settings` always refuses. Set together with
    /// `dpi_readonly`.
    pub read_only: bool,
}

pub const NO_ONBOARD: Onboard = Onboard {
    lighting: None,
    remappable: &[],
    button_actions: &[],
    macro_slots: 0,
    macro_min_events: 1,
    macro_max_events: 0,
    macro_max_delay: 0,
    macro_modes: &[],
    macro_max_count: 0,
    macro_whole_pool: false,
    macro_readable: false,
    macro_max_held: 0,
    macro_keys_only: false,
    macro_budget: None,
    macro_needs_button: false,
    macro_max_buttons: 0,
    macro_slot_is_button: false,
    macro_one_mode: false,
    settings_volatile: false,
    button_labels: &[],
    wheel_limited: false,
    wheel_no_hold: false,
    combo_max_keys: 0,
    no_key_combos: false,
    stages_editable: false,
    profiles: 0,
    profiles_buttons_only: false,
    profile_may_overwrite: false,
    buttons_on_pc: false,
    save_permanent: false,
    dpi_readonly: false,
    stages_on_save: false,
    buttons_on_save: false,
    rate_on_save: false,
    light_on_save: false,
    light_names: &[],
    screen: None,
    save_unknown_to_first: false,
    read_only: false,
};

/// The DPI light of the mouse.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Lighting {
    /// One colour per DPI stage.
    pub stage_colors: bool,
    /// (value, Indonesian label)
    pub effects: &'static [(u8, &'static str)],
    /// Lowest and highest level.
    pub brightness: (u8, u8),
    pub speed: (u8, u8),
}

/// One choice for a button.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct ButtonAction {
    pub group: &'static str,
    /// Indonesian label (the window translates it).
    pub label: &'static str,
    pub code: Button,
}

/// First byte of a button code that is the mouse's own record, not a Wispmouse action.
pub const RAW_BUTTON: u8 = 0xC0;
/// A button nothing is known about: shown as "?", never written.
pub const UNKNOWN_BUTTON: Button = [RAW_BUTTON, 0xFF, 0xFF, 0xFF];

/// The buttons to store with a setup. `read`: the mouse's caps have buttons (`Caps::buttons`); a mouse whose buttons Wispmouse cannot read shows
/// the stock layout as a stand-in, which must not be written once it can (then each button stays as the mouse has it).
pub fn stored_buttons(read: bool, b: [Button; 8]) -> [Button; 8] {
    if read { b } else { [UNKNOWN_BUTTON; 8] }
}

/// The (static) caps of the driver a stored setup came from; "" = the old Spirit-only app.
pub fn caps_of(driver: &str) -> Option<&'static Caps> {
    let id = if driver.is_empty() { "spirit" } else { driver };
    caps_all().into_iter().find(|c| c.id == id)
}

/// Polling rates of the mouse with caps id `driver` ("" = the old Spirit-only app).
fn rates_of(driver: &str) -> &'static [u16] {
    caps_of(driver).map_or(&[], |c| c.rates_hz)
}

/// `rate_idx` of a setup from `driver`, in Hz. Stored next to the index, whose meaning changes with the driver's list.
pub fn rate_hz_of(driver: &str, rate_idx: u8) -> Option<u16> {
    rates_of(driver).get((rate_idx as usize).checked_sub(1)?).copied()
}

/// The polling stored with a setup. `exact`: it was read from the list of the mouse itself (1.0.8 and newer). Without it
/// the Hz may be wrong for the same mouse, and the index into that mouse's own list counts, as it did in 1.0.7.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StoredHz {
    pub hz: u16,
    pub exact: bool,
}

/// The index in today's list of a setup loaded from a file, and its Hz. Files without `hz` mean the list the driver had
/// then. 0 (keep what the mouse has) when the driver no longer offers that rate: never the nearest one.
/// With `hz` nothing moves: up to 1.0.7 that Hz came from the driver's static list, which is not the list of every model
/// (MCHOSE without 125 Hz, Vancer), so only the index is right there; see `StoredHz`.
pub fn loaded_rate(driver: &str, rate_idx: u8, hz: Option<u16>) -> (u8, Option<u16>) {
    let then: &[u16] = if driver == "razer" { &[125, 250, 500, 1000] } else { rates_of(driver) };
    if hz.is_some() {
        return (rate_idx, hz);
    }
    let Some(hz) = (rate_idx as usize).checked_sub(1).and_then(|i| then.get(i)).copied() else { return (rate_idx, None) };
    (rates_of(driver).iter().position(|&r| r == hz).map_or(0, |i| i as u8 + 1), Some(hz))
}

/// The debounce of a setup loaded from a file. The Noir M1 driver stored 0 before it could read it (`own`: the file is
/// newer than that): never written, the mouse keeps its own.
pub fn loaded_debounce(driver: &str, own: bool, ms: u8) -> u8 {
    if !own && matches!(driver, "noir-m1nex" | "noir-m1lite") { compx::DEB_KEEP } else { ms }
}

/// The buttons of a setup loaded from a file. Files from before `own` was stored hold stand-ins for every mouse but the
/// Spirit ("" = the old Spirit-only app), whose buttons were the only ones read then.
pub fn loaded_buttons(driver: &str, own: bool, b: [Button; 8]) -> [Button; 8] {
    if own || matches!(driver, "" | "spirit") {
        b
    } else {
        [UNKNOWN_BUTTON; 8]
    }
}

impl Caps {
    /// The number of DPI stages can be set to `n`.
    pub fn takes_stages(&self, n: u8) -> bool {
        self.onboard.stages_editable && (1..=self.max_stages).contains(&n)
    }

    /// A record of the mouse this app cannot name ("Kustom"): shown, but never written.
    pub fn unknown_button(&self, b: &Button) -> bool {
        b[0] == RAW_BUTTON && !self.onboard.button_actions.iter().any(|a| a.code == *b)
    }
}

/// App config folder (set at start), where a driver keeps the mouse's original memory before its first change.
#[cfg(not(test))]
pub static CONFIG_DIR: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
#[cfg(test)]
pub static CONFIG_DIR: test_dir::TestDir = test_dir::TestDir;

/// `CONFIG_DIR` in tests: tests run at the same time, so each thread has its own folder (gone when the thread ends).
#[cfg(test)]
pub mod test_dir {
    use std::path::PathBuf;

    pub struct TestDir;
    struct Folder(&'static PathBuf);

    impl Drop for Folder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(self.0);
        }
    }

    thread_local! {
        static FOLDER: Folder = {
            let dir = std::env::temp_dir().join(format!("wisp-test-{}-{:?}", std::process::id(), std::thread::current().id()));
            let _ = std::fs::remove_dir_all(&dir); // left by an old process with this id
            Folder(Box::leak(Box::new(dir)))
        };
    }

    impl TestDir {
        pub fn get(&self) -> Option<&'static PathBuf> {
            Some(FOLDER.with(|f| f.0))
        }
        /// The folder is fixed in tests.
        pub fn set(&self, dir: PathBuf) -> Result<(), PathBuf> {
            Err(dir)
        }
    }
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
    /// Rates of the caps this mouse takes with its 4K / 8K receiver but not over the link in use. None = not known.
    pub rates_need_dongle: Option<Vec<u16>>,
    pub dpi_ranges: Option<Vec<DpiRange>>,
    pub debounce_opts: Option<Vec<u8>>,
    /// Button slots this model remaps, when fewer than `Onboard::remappable`.
    pub remappable: Option<Vec<usize>>,
}

/// One mouse-specific setting shown in the "Sensor" panel, stored in `Settings.extras[key]`.
#[derive(Clone, Debug, PartialEq)]
pub struct Extra {
    pub key: &'static str,
    /// Indonesian label (the window translates it).
    pub label: &'static str,
    /// (wire value, label) choices; a toggle is [(0, "Mati"), (1, "Nyala")]. Empty = a slider, with its range in
    /// `SLIDERS` by `key`.
    pub options: &'static [(u16, &'static str)],
}

/// A slider setting. Its value in `Settings.extras` is the i16 bits (`v as i16`; -30 = 65506), a plain number in JSON.
#[derive(Serialize, Clone, Copy, Debug, PartialEq)]
pub struct Slider {
    pub min: i16,
    pub max: i16,
    pub step: i16,
    pub unit: &'static str,
}

/// Every slider setting by its `Extra::key`; a key means the same on every mouse.
pub const SLIDERS: &[(&str, Slider)] = &[
    ("angle_tune", Slider { min: -30, max: 30, step: 1, unit: "°" }),
    ("angle", Slider { min: -90, max: 90, step: 1, unit: "°" }),
    ("sensor_center", Slider { min: -100, max: 100, step: 1, unit: "" }),
    ("lift_off", Slider { min: 2, max: 26, step: 1, unit: "" }),
    ("landing", Slider { min: 1, max: 25, step: 1, unit: "" }),
];

pub fn slider(key: &str) -> Option<Slider> {
    SLIDERS.iter().find(|(k, _)| *k == key).map(|(_, s)| *s)
}

impl Extra {
    /// `v` is one of the choices, or on the slider.
    pub fn accepts(&self, v: u16) -> bool {
        if !self.options.is_empty() {
            return self.options.iter().any(|(w, _)| *w == v);
        }
        slider(self.key).is_some_and(|s| (s.min..=s.max).contains(&(v as i16)) && (v as i16 - s.min) % s.step == 0)
    }
}

impl Serialize for Extra {
    fn serialize<S: serde::Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        #[derive(Serialize)]
        struct Kind {
            r#type: &'static str,
            #[serde(flatten)]
            range: Slider,
        }
        let kind = slider(self.key).filter(|_| self.options.is_empty()).map(|range| Kind { r#type: "slider", range });
        let mut s = ser.serialize_struct("Extra", 3 + kind.is_some() as usize)?;
        s.serialize_field("key", self.key)?;
        s.serialize_field("label", self.label)?;
        s.serialize_field("options", self.options)?;
        if let Some(k) = &kind {
            s.serialize_field("kind", k)?;
        }
        s.end()
    }
}

pub const TOGGLE: &[(u16, &str)] = &[(0, "Mati"), (1, "Nyala")];

/// What only a stored onboard profile holds (`Onboard::buttons_on_save`): the running profile as it was read.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Stored {
    /// The profile's sector and content, and which profiles are enabled; the window sends it back with its edit.
    pub rev: u32,
    pub name: String,
    /// Which profiles are enabled, index 0 = profile 1.
    pub enabled: Vec<bool>,
    /// The G-Shift layer (`State.buttons` is the main one).
    pub gshift: [Button; 8],
}

/// The window's edit for the permanent save. A field left out stays as the mouse has it.
#[derive(serde::Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Draft {
    /// `Stored::rev` the edit started from; needed for everything below but `settings`.
    pub rev: Option<u32>,
    #[serde(skip)]
    pub settings: Option<Settings>,
    pub buttons: Option<[Button; 8]>,
    pub gshift: Option<[Button; 8]>,
    pub name: Option<String>,
    /// For `Onboard::light_on_save`: the light as the window shows it, changed or not.
    pub light: Option<Light>,
    /// Profiles to have enabled, index 0 = profile 1.
    pub enabled: Option<Vec<bool>>,
    /// Filled by the app from its own store, never by the window.
    #[serde(skip)]
    pub macros: Vec<Option<crate::prefs::Macro>>,
}

thread_local! {
    /// While a driver's `connect` runs on this thread (`Ctx::opening`).
    static OPENING: std::cell::Cell<Option<Readings>> = const { std::cell::Cell::new(None) };
    /// Nothing is told to the window now (`Ctx::quietly`).
    static QUIET: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The readings in State that belong to one mouse: true = the driver that is connecting has set it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Readings {
    pub firmware: bool,
    pub settings: bool,
    pub buttons: bool,
    pub stored: bool,
    pub battery: bool,
    pub light: bool,
    pub profile: bool,
}

impl Readings {
    /// Runs `f`. It finds the readings it has not set empty: a value left by the previous mouse may be the same as the
    /// new one, so comparing before and after would miss it. What it leaves empty is put back.
    fn watch(&mut self, s: &mut State, f: impl FnOnce(&mut State)) {
        fn hide<T>(v: &mut Option<T>, set: bool) -> Option<T> {
            if set { None } else { v.take() }
        }
        fn show<T>(v: &mut Option<T>, old: Option<T>, set: &mut bool) {
            *set = v.is_some();
            if !*set {
                *v = old;
            }
        }
        let firmware = hide(&mut s.firmware, self.firmware);
        let settings = hide(&mut s.settings, self.settings);
        let buttons = hide(&mut s.buttons, self.buttons);
        let stored = hide(&mut s.stored, self.stored);
        let battery = hide(&mut s.battery, self.battery);
        let light = hide(&mut s.light, self.light);
        let profile = hide(&mut s.profile, self.profile);
        f(s);
        show(&mut s.firmware, firmware, &mut self.firmware);
        show(&mut s.settings, settings, &mut self.settings);
        show(&mut s.buttons, buttons, &mut self.buttons);
        show(&mut s.stored, stored, &mut self.stored);
        show(&mut s.battery, battery, &mut self.battery);
        show(&mut s.light, light, &mut self.light);
        show(&mut s.profile, profile, &mut self.profile);
    }
}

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
            match OPENING.get() {
                Some(mut set) => {
                    set.watch(&mut s, f);
                    OPENING.set(Some(set));
                }
                None => {
                    // a driver's own reads put readings here as they came: one without a level never wipes a known level
                    let had = (s.caps.as_ref().map(|c| c.id), s.battery.clone());
                    f(&mut s);
                    if s.caps.as_ref().map(|c| c.id) == had.0 {
                        s.battery = s.battery.take().map(|b| b.keep(had.1.as_ref()));
                    }
                }
            }
            s.clone()
        };
        if !QUIET.get() {
            (self.on_event)(&snap, ev);
        }
    }

    /// What `f` puts in State is not shown until something is told after it.
    pub fn quietly<T>(f: impl FnOnce() -> T) -> T {
        let before = QUIET.replace(true);
        let r = f();
        QUIET.set(before);
        r
    }

    /// The mouse answered, but without a level: the one shown is from earlier.
    pub fn level_is_old(&self) {
        if self.state().battery.is_some_and(|b| b.percent.is_some() && !b.stale) {
            self.update(|s| s.battery = s.battery.take().map(Battery::old));
        }
    }

    /// Runs a driver's `connect` and says which readings it put in State. The others still are the previous mouse's.
    pub fn opening<T>(&self, connect: impl FnOnce() -> T) -> (T, Readings) {
        OPENING.set(Some(Readings::default()));
        let r = connect();
        (r, OPENING.take().unwrap_or_default())
    }

    /// After a driver panicked: what it held is free again.
    pub fn recover(&self) {
        OPENING.set(None);
        QUIET.set(false);
        self.shared.clear_poison();
    }

    pub fn emit(&self, ev: Event) {
        let snap = self.state();
        if !QUIET.get() {
            (self.on_event)(&snap, ev);
        }
    }
}

/// Error when the mouse is on another onboard profile than the one a change was made for.
pub const OTHER_PROFILE: &str = "Profil di mouse baru berganti; cek lagi lalu terapkan.";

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
    /// Finds this driver's rule in privacy.rs (what a recording may show). Never implemented by a driver.
    fn type_name(&self) -> &'static str {
        std::any::type_name::<Self>()
    }
    /// Open the mouse if one of its interfaces is present; sets connected/mode/cable in State. Readings it sets here
    /// (`Readings`) stay; those it does not set go when another mouse was open before.
    fn connect(&mut self, cx: &Ctx) -> Connect;
    fn is_open(&self) -> bool;
    fn release(&mut self);
    /// Drop every wait and cached answer that keeps `connect` from asking a device again. Called when this mouse's kind of
    /// device was plugged in or pulled out, and before the quick retries after that: a mouse needs a few seconds to
    /// link to its receiver again, so an earlier silence says nothing. Never called on the open mouse.
    /// Only for waits: a driver without one needs nothing here, the worker opens and reads the mouse again by itself.
    fn forget_waits(&mut self) {}
    /// Called every few seconds while open: true when an interface was plugged in or pulled out (reconnect).
    fn plug_changed(&mut self) -> bool;
    /// Firmware, battery, settings, buttons into State. Settings only from an answer that was checked: a receiver gives an
    /// empty block (all 00 or FF) while its mouse is not linked, and what is in State is not asked for again. Until they
    /// are there the worker calls this again and again, and opens the mouse anew (`Worker::keep_up`).
    fn read_all(&mut self, cx: &Ctx);
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery>;
    /// Stores what the mouse runs now in its flash (`Onboard::save_permanent`). Only from the user's own button, never
    /// from presets, app rules, the battery saver, undo or apply. The driver reads the mouse again, keeps a backup and
    /// refuses when the mouse holds something else than State shows.
    fn save_to_mouse(&mut self, _cx: &Ctx) -> Result<(), String> {
        Err("Mouse ini tidak punya simpan permanen.".into())
    }
    /// A read-only text report of what the open mouse answers, for its owner to send (no serial numbers, no user text).
    /// Only from the user's own button. None = this driver has none.
    fn diagnose(&mut self, _cx: &Ctx) -> Option<String> {
        None
    }
    /// `save_to_mouse` with the window's edit, for what Apply cannot change because only the stored profile holds it
    /// (`Onboard::stages_on_save`, `buttons_on_save`, `light_on_save`). Same rules: only from the user's own button.
    fn save_draft(&mut self, cx: &Ctx, _draft: Draft) -> Result<(), String> {
        self.save_to_mouse(cx)
    }
    /// Protocol family: (vendor id, HID usage page) pairs this driver can also open when the USB id is in no driver's
    /// `usb_ids` (a new model of a known family). `connect` finds them with [`unlisted`], identifies the mouse with a
    /// read-only request first, and opens it only when the answer fits its protocol. Empty = only its own ids.
    fn family(&self) -> &'static [(u16, u16)] {
        &[]
    }
    /// False while the open mouse came in through `family` and its model is not in the driver's list: `caps()` then
    /// offers only basic settings (DPI, polling, LOD, debounce within the family's safe limits; no buttons, macros or
    /// light), and the window shows "model belum dikenal".
    fn model_known(&self) -> bool {
        true
    }
    /// Called on the battery tick while the mouse answers: ask for the model again if it was not known.
    fn refresh_model(&mut self, _cx: &Ctx) {}
    /// Read the settings again right before a one-field change (tray stage/polling, battery saver). Drivers that
    /// do not hear the mouse's DPI button return what the mouse has now (and put it in State). Ok(None) = State is
    /// current, use it; Err = the re-read was not answered, so the change is dropped (State may be stale and would
    /// write back a stage the user did not pick).
    /// Every driver that writes whole settings needs this: the worker uses it to keep what changed on the mouse since
    /// the window last saw it (`device::rebase`).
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
    /// Puts the saved macros (index = slot) in the mouse. A slot in `keep` that holds another macro is not replaced
    /// (Err): another button plays it.
    fn upload_macro(&mut self, _cx: &Ctx, _slots: &[Option<Macro>], _keep: &[u8]) -> Result<(), String> {
        Err("Mouse ini belum mendukung macro.".into())
    }
    /// Write the DPI light; a None field stays as it is.
    fn apply_light(&mut self, _cx: &Ctx, _new: &Light) -> Result<(), String> {
        Err("Mouse ini belum mendukung atur lampu.".into())
    }
    /// The picture on the mouse's own screen (`Onboard::screen`): row by row, 8 pixels to a byte, the leftmost in the
    /// highest bit, 1 = lit. Read only when the window asks for it. It is the user's own, so it goes into no report.
    fn screen(&mut self, _cx: &Ctx) -> Result<Vec<u8>, String> {
        Err(NO_SCREEN.into())
    }
    fn set_screen(&mut self, _cx: &Ctx, _new: &[u8]) -> Result<(), String> {
        Err(NO_SCREEN.into())
    }
    /// Switch to onboard profile `n` (1-based) and read everything again.
    fn set_profile(&mut self, _cx: &Ctx, _n: u8) -> Result<(), String> {
        Err("Mouse ini tidak punya profil onboard.".into())
    }
}

const NO_SCREEN: &str = "Mouse ini tidak punya layar yang gambarnya bisa diganti.";

/// Checks `new` against the mouse's caps before anything is sent: DPI range/step, stage, rate index, debounce,
/// and every extra value must be one of its listed options. `max_dpi` is the model's limit (firmware or caps).
/// Drivers call this first in `apply_settings` (and may check more themselves).
pub fn check_settings(c: &Caps, max_dpi: u16, new: &Settings, cur: &Settings) -> Result<(), String> {
    if new.dpi_count != cur.dpi_count && !c.takes_stages(new.dpi_count) {
        return Err(if c.onboard.stages_editable { format!("jumlah stage DPI harus 1..{}", c.max_stages) } else { "jumlah stage DPI tidak boleh diubah".into() });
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
        if !x.accepts(*v) {
            return Err(format!("nilai {v} tidak valid untuk {}", x.label));
        }
    }
    Ok(())
}

/// Every driver, tried in this order when looking for a mouse.
pub fn all() -> Vec<Box<dyn Driver>> {
    vec![
        // AJAZZ AJ199 / AJ139 / AJ179 (A8A4/A8A5:2266; on 2255 only names with AJAZZ/AJ139/AJ179); before Spirit
        Box::new(ajazz_yjx::AjazzYjx::default()),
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
        Box::new(compx_brands::CompxBrand::new(&compx_brands::ATK_3955)),
        // ATK BITMOUSE (newer A9 etc.): usage page FF05 only, never a Compx (FF04) ATK mouse
        Box::new(bitmouse::Bitmouse::new(&bitmouse::B3311)),
        Box::new(bitmouse::Bitmouse::new(&bitmouse::B3315)),
        Box::new(bitmouse::Bitmouse::new(&bitmouse::B3395SE)),
        Box::new(bitmouse::Bitmouse::new(&bitmouse::B26K)),
        Box::new(bitmouse::Bitmouse::new(&bitmouse::B3395U)),
        Box::new(bitmouse::Bitmouse::new(&bitmouse::B3950DM)),
        Box::new(bitmouse::Bitmouse::new(&bitmouse::B3950U)),
        Box::new(bitmouse::Bitmouse::new(&bitmouse::B3955)),
        // before Fantech: Teevolution shares 3554:F520/F523 with it (told apart by CID)
        Box::new(compx_om::driver(compx_om::Brand::Teevolution)),
        Box::new(compx_om::driver(compx_om::Brand::Lamzu)),
        Box::new(compx_om::driver(compx_om::Brand::Scyrox)),
        Box::new(compx_om::driver(compx_om::Brand::Zaopin)),
        Box::new(compx_om::driver(compx_om::Brand::GravaStar)),
        Box::new(compx_om::driver(compx_om::Brand::Pulsar)),
        Box::new(compx_om::driver(compx_om::Brand::Vgn)),
        Box::new(xvi::pwnage()),
        Box::new(xvi::lamzu()),
        Box::new(instant::instant()),
        Box::new(pulsar::xs1()),
        Box::new(pulsar::pro()),
        Box::new(fantech::Fantech::new(&fantech::FANTECH_3395)),
        Box::new(fantech::Fantech::new(&fantech::FANTECH_3311)),
        Box::new(fantech::Fantech::new(&fantech::FANTECH_3325)),
        // Noir M1 Nex / M1 Lite: same app and 3554:F500/F501 ids as the Fantech groups, claimed only on their CID/MID
        Box::new(fantech::Fantech::new(&fantech::NOIR_M1NEX)),
        Box::new(fantech::Fantech::new(&fantech::NOIR_M1LITE)),
        // Rexus Daxa Air: same 25A7:FA7B/FA7C as the Inno X1, claimed only on Rexus CID/MID (Inno releases foreign CIDs)
        Box::new(rexus::Rexus::new(&rexus::REXUS_3370)),
        Box::new(rexus::Rexus::new(&rexus::REXUS_3395)),
        Box::new(inno::Inno::default()),
        Box::new(vortex_x3pro::X3Pro::default()),
        Box::new(vortex_ignix2::IgnixV2::new(&vortex_ignix2::V2)),
        Box::new(vortex_ignix2::IgnixV2::new(&vortex_ignix2::PRO)),
        Box::new(vortex_xtreme::Xtreme::new(&vortex_xtreme::P3950)),
        Box::new(vortex_xtreme::Xtreme::new(&vortex_xtreme::P3341)),
        Box::new(yjx::Yjx::new(&yjx::NOVA)),
        Box::new(yjx::Yjx::new(&yjx::ATLAS)),
        Box::new(atlas3315::Atlas3315::default()),
        Box::new(icarus::Icarus::default()),
        Box::new(spiritpro8k::SpiritPro8k::new(&spiritpro8k::SPIRIT_PRO_8K)),
        Box::new(spiritpro8k::SpiritPro8k::new(&spiritpro8k::SPIRIT_PRO_8K_V2)),
        Box::new(gearhub::GearHub::default()),
        Box::new(angrymiao::AngryMiao::default()),
        Box::new(aj200p::Aj200p::default()),
        Box::new(keychron::Keychron::default()),
        Box::new(keychron_hs::KeychronHs::default()),
        Box::new(keychron_nape::KeychronNape::default()),
        Box::new(angrymiao_am35::Am35::default()),
        Box::new(ajazz_nj::AjazzNj::default()),
        Box::new(rapoo_vt9::RapooVt9::default()),
        Box::new(irisv2::IrisV2::default()),
        Box::new(logitech::Logitech::default()),
        Box::new(razer::Razer::new(&razer::PROVEN)),
        Box::new(razer::Razer::new(&razer::VIPER_HS)),
        Box::new(razer::Razer::new(&razer::BASILISK)),
        // Razer mice ported from OpenMouse
        Box::new(razer_om::RazerOm::new(&razer_om::WIRED_MICE)),
        Box::new(razer_om::RazerOm::new(&razer_om::WIRELESS_MICE)),
        Box::new(razer_om::RazerOm::new(&razer_om::VIPER_V2_PRO)),
        Box::new(razer_om::RazerOm::new(&razer_om::VIPER_V3)),
        Box::new(razer_om::RazerOm::new(&razer_om::VIPER_V3_HS)),
        Box::new(razer_om::RazerOm::new(&razer_om::VIPER_MINI)),
        Box::new(razer_om::RazerOm::new(&razer_om::BASILISK_PRO)),
        Box::new(razer_om::RazerOm::new(&razer_om::BASILISK_V3_MICE)),
        Box::new(razer_om::RazerOm::new(&razer_om::DIAMONDBACK_MICE)),
        Box::new(steelseries::SteelSeries::new(&steelseries::PRIME)),
        Box::new(steelseries::SteelSeries::new(&steelseries::PRIME_PLUS)),
        Box::new(steelseries::SteelSeries::new(&steelseries::AEROX3_GEN2)),
        Box::new(steelseries_rival700::Rival700::default()),
        Box::new(holtek::redragon()),
        Box::new(holtek::venus()),
        Box::new(sinowealth::bank()),
        Box::new(sinowealth::sw520()),
        Box::new(jm03::jm03()),
        Box::new(dareu::dareu()),
        Box::new(motospeed::motospeed()),
        Box::new(redgear::redgear()),
        Box::new(a4tech::a4tech()),
        Box::new(aula590::aula590()),
        Box::new(corsair::Corsair::new(&corsair::LEGACY)),
        Box::new(corsair::Corsair::new(&corsair::BRAGI)),
        Box::new(dell::Dell::new(dell::Model::Ms900)),
        Box::new(dell::Dell::new(dell::Model::Receiver)),
        Box::new(steelseries::SteelSeries::new(&steelseries::WIRELESS)),
        Box::new(steelseries::SteelSeries::new(&steelseries::OTHER)),
        // big brands ported from OpenMouse
        Box::new(microsoft::Microsoft::new(&microsoft::PRO)),
        Box::new(microsoft::Microsoft::new(&microsoft::CLASSIC)),
        Box::new(hyperx::HyperX::new(&hyperx::HASTE)),
        Box::new(hyperx_universal::HyperXUniversal::new(&hyperx_universal::HASTE2S)),
        Box::new(hyperx_universal::HyperXUniversal::new(&hyperx_universal::HASTE2W)),
        Box::new(roccat::Roccat::default()),
        Box::new(roccat_kone_xp::KoneXp::default()),
        Box::new(asus::Asus::new(&asus::GLADIUS2)),
        Box::new(asus::Asus::new(&asus::TUF_M5)),
        Box::new(asus::Asus::new(&asus::TUF_M3)),
        Box::new(asus::Asus::new(&asus::STRIX_IMPACT3)),
        Box::new(asus::Asus::new(&asus::HARPE_ACE_MINI)),
        Box::new(asus::Asus::new(&asus::HARPE_ACE)),
        Box::new(coolermaster_mm712::Mm712::default()),
        Box::new(coolermaster::CoolerMaster::default()),
        Box::new(thermaltake::Thermaltake::default()),
        Box::new(moddo::moddo()),
        Box::new(eightbitdo::eightbitdo()),
        Box::new(incott::incott()),
        // Premium mice ported from OpenMouse
        Box::new(endgame_op1::EggOp1::new(&endgame_op1::EGG_8K)),
        Box::new(endgame_op1::EggOp1::new(&endgame_op1::EGG_8K_V2)),
        Box::new(endgame_op1::EggOp1::new(&endgame_op1::EGG_EL1)),
        Box::new(endgame_op1::EggOp1::new(&endgame_op1::EGG_4K)),
        Box::new(endgame_op1::EggOp1::new(&endgame_op1::EGG_4K_V2)),
        Box::new(endgame_ot::EggOt::default()),
        Box::new(hitscan::Hitscan::default()),
        Box::new(hitscan::HitscanXvi::default()),
        Box::new(finalmouse::Finalmouse::default()),
        Box::new(zaunkoenig::Zaunkoenig::new(&zaunkoenig::M3K)),
        Box::new(zaunkoenig::Zaunkoenig::new(&zaunkoenig::M2K)),
        Box::new(glorious_model_i::GloriousModelI::default()),
        Box::new(glorious_sinowealth::GloriousSinowealth::default()),
        // family drivers that take only unlisted ids
        Box::new(razer_om::RazerOm::new(&razer_om::UNKNOWN)),
        Box::new(endgame_we::EggWe::default()),
        Box::new(hyperx::HyperX::new(&hyperx::FAMILY)),
        Box::new(hyperx_universal::HyperXUniversal::new(&hyperx_universal::FAMILY)),
        Box::new(vaxee::Vaxee::default()),
        Box::new(hecate::hecate()),
        Box::new(gwolves_xvi::gwolves()),
        Box::new(wlmouse_4k::beast_x_4k()),
        Box::new(wlmouse_v2::beast_x_v2()),
        Box::new(gwolves_hs::gwolves_hs()),
        Box::new(ninjutso::ninjutso()),
        Box::new(wallhack::wallhack()),
        Box::new(orbital::orbital()),
        Box::new(redragon_m933::m933()),
        Box::new(attackshark_v2air::v2air()),
        Box::new(rawm::Rawm::default()),
        Box::new(darmoshark::Darmoshark::default()),
        Box::new(huawei::Huawei::default()),
        Box::new(xiaomi::Xiaomi::default()),
        Box::new(rapoo::Rapoo::default()),
        Box::new(mchose::mchose()),
        Box::new(mchose::mchose_v3()),
        // detected-only drivers last: they connect without sending anything and would hide a mouse we can set
        Box::new(razer::Razer::new(&razer::OTHER)),
        Box::new(inno::InnoX2::default()),
        Box::new(noir::NoirDetected::default()),
        Box::new(holtek::fater()),
        Box::new(xctech::xctech()),
        Box::new(bytech::bytech()),
        Box::new(amkette::amkette()),
        Box::new(delux::delux()),
        Box::new(finalmouse::FinalmouseSlx::default()),
        Box::new(glorious_classic::glorious_classic()),
        Box::new(glorious_core2::glorious_core2()),
        Box::new(glorious_o2::glorious_o2()),
    ]
}

/// Caps of every driver (supported-mice list, stats, official-app check).
pub fn caps_all() -> Vec<&'static Caps> {
    all().iter().map(|d| d.caps()).collect()
}

/// The last battery answer of a Compx mouse, for `diagnose`: the first 10 bytes only, because what a firmware leaves after
/// them is not known. `mv_known`: the official code of this mouse reads [8..9] as millivolts.
pub fn battery_note(raw: Option<&BatteryRaw>, mv_known: bool, cx: &Ctx) -> String {
    let ago = |t: std::time::Instant| format!("{} detik lalu", t.elapsed().as_secs());
    let mut out = match raw {
        None => "Balasan baterai mentah: belum ada".to_string(),
        Some((r, at)) => {
            let hex: Vec<String> = r.iter().map(|b| format!("{b:02X}")).collect();
            format!(
                "Balasan baterai mentah ({}): {}\n[6] level: {}, [7] mengisi: {}, [8..9] mungkin mV{}: {}",
                ago(*at),
                hex.join(" "),
                r[6],
                r[7],
                if mv_known { "" } else { " (belum terbukti)" },
                u16::from_be_bytes([r[8], r[9]])
            )
        }
    };
    out += &match cx.state().battery.filter(|b| b.percent.is_some()) {
        Some(b) => format!("\nLevel terakhir yang benar-benar terbaca: {}", ago(b.at.0)),
        None => "\nLevel belum pernah terbaca".into(),
    };
    out
}

/// First 10 bytes of a battery answer and when it came.
pub type BatteryRaw = ([u8; 10], std::time::Instant);

pub fn battery_raw(r: &[u8]) -> Option<BatteryRaw> {
    Some((r.get(..10)?.try_into().ok()?, std::time::Instant::now()))
}

/// Every USB id some driver lists in its caps (cached; built once from all drivers).
pub fn listed_ids() -> &'static std::collections::HashSet<(u16, u16)> {
    static IDS: std::sync::OnceLock<std::collections::HashSet<(u16, u16)>> = std::sync::OnceLock::new();
    IDS.get_or_init(|| caps_all().iter().flat_map(|c| c.usb_ids.iter().copied()).collect())
}

/// A plugged-in id that a protocol family may try: in no driver's list and not one of the ids nothing opens.
pub fn is_unlisted(id: (u16, u16)) -> bool {
    !listed_ids().contains(&id) && !crate::device::never_opened(id)
}

/// The text of a failed change after the old values were written back. `back`: a read showed them in the mouse again.
pub fn after_rollback(why: String, back: bool) -> String {
    let why = why.strip_suffix(PUT_BACK).unwrap_or(&why);
    format!("{why}{}", if back { PUT_BACK } else { NOT_PUT_BACK })
}
const PUT_BACK: &str = ", dikembalikan";
const NOT_PUT_BACK: &str = "; setting lama gagal dikembalikan, cek lagi isi mouse";

/// Plugged-in product ids of `vid` that no driver lists, that have a HID collection on usage page `page` and also a
/// mouse one (`mouse_like`): what a protocol family (`Driver::family`) may open. Only lists paths and reads
/// descriptors; nothing is sent.
pub fn unlisted(vid: u16, page: u16) -> Vec<u16> {
    crate::hid::present_ids()
        .into_iter()
        .filter(|&(v, p)| v == vid && is_unlisted((v, p)))
        .filter(|&(v, p)| {
            let cols: Vec<_> = crate::hid::collections(v, p).into_iter().map(|(_, c)| c).collect();
            family_may_ask(&cols, page)
        })
        .map(|(_, p)| p)
        .collect()
}

/// One plugged-in device as the diagnostic sees it.
pub struct SeenDevice {
    pub vid: u16,
    pub pid: u16,
    pub name: String,
    /// (interface number from the path, collection)
    pub collections: Vec<(Option<u8>, crate::hid::Collection)>,
}

/// Worth listing when no driver does: it has a mouse collection or a vendor-defined page, and is not a keyboard
/// (keyboards have a keyboard collection and no mouse one; hubs and audio only show consumer / telephony pages).
pub fn worth_listing(d: &SeenDevice) -> bool {
    let has = |f: &dyn Fn(&crate::hid::Collection) -> bool| d.collections.iter().any(|(_, c)| f(c));
    let mouse = has(&|c| c.page == 1 && c.usage == 2);
    let vendor = has(&|c| c.page >= 0xFF00);
    let keyboard = has(&|c| c.page == 1 && c.usage == 6);
    (mouse || vendor) && !(keyboard && !mouse)
}

/// One device of a report: VID:PID, product string and `status` (may be empty), then each HID collection.
pub fn device_lines(d: &SeenDevice, status: &str) -> String {
    let name = if d.name.is_empty() { "(tanpa nama)" } else { d.name.as_str() };
    let mut out = format!("\n{:04X}:{:04X}  {name}\n", d.vid, d.pid);
    if !status.is_empty() {
        out += &format!("  {status}\n");
    }
    for (mi, c) in &d.collections {
        let mi = mi.map_or(String::from("-"), |m| format!("{m:02X}"));
        out += &format!(
            "  MI_{mi}  page 0x{:04X} usage 0x{:04X}  in {} out {} feature {}\n",
            c.page, c.usage, c.in_len, c.out_len, c.feature_len
        );
    }
    out
}

/// The plugged-in devices `ids` with their collections and product string (query-only access; no path, no serial number).
pub fn seen(ids: Vec<(u16, u16)>) -> Vec<SeenDevice> {
    ids.into_iter()
        .map(|(vid, pid)| {
            let cols = crate::hid::collections(vid, pid);
            let name = crate::hid::product_strings(&cols).into_iter().find(|n| !n.is_empty()).unwrap_or_default();
            let collections = cols.into_iter().map(|(p, c)| (crate::hid::interface_of(&p), c)).collect();
            SeenDevice { vid, pid, name, collections }
        })
        .collect()
}

/// A protocol family may probe an unlisted id only when its descriptors look like a mouse's: some collection is a
/// mouse (generic desktop / mouse). A keyboard, phone part or other device on a shared vendor id has none, and no
/// frame is ever sent to it.
pub fn mouse_like(cols: &[crate::hid::Collection]) -> bool {
    cols.iter().any(|c| c.page == 1 && c.usage == 2)
}

/// A family on usage page `page` may send its read-only identify to a device with these collections.
fn family_may_ask(cols: &[crate::hid::Collection], page: u16) -> bool {
    cols.iter().any(|c| c.page == page) && mouse_like(cols)
}

/// The same as `unlisted`, which already takes only ids with a mouse collection.
pub fn unlisted_mice(vid: u16, page: u16) -> Vec<u16> {
    unlisted(vid, page)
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
    /// Its setups hold a real debounce (`debounce_max` > 0). 255 in one is still "keep what the mouse has".
    pub debounce: bool,
    /// Its setups hold a real scroll direction (`Caps::scroll_reverse`).
    pub scroll_reverse: bool,
    /// Never opened now (`HIDDEN`): shown only as "not supported yet", not counted.
    pub hidden: bool,
}

/// Drivers that never open a mouse now, marked `hidden` in the "supported mice" list: AERO shares 3554:FB35/FB36
/// with the Ignix Xtreme and nothing proven tells them apart (compx.rs returns Absent, device.rs `NEVER_OPENED`).
/// The one exception: redragon_m933.rs opens FB35 only for an M933-ULT, after its CID/MID answer matches.
pub const HIDDEN: &[&str] = &["aero"];

pub fn supported() -> Vec<Supported> {
    caps_all()
        .into_iter()
        .flat_map(|c| c.models.iter().map(move |m| Supported {
            name: m,
            driver: c.id,
            verified: c.verified,
            settings: c.settings,
            debounce: c.debounce_max > 0,
            scroll_reverse: c.scroll_reverse,
            hidden: HIDDEN.contains(&c.id),
        }))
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
        // as many stages as the mouse has (`Settings` holds 8)
        let stages = c.max_stages.clamp(1, s.dpi.len() as u8);
        s.dpi_count = stages;
        (s.dpi[6], s.dpi[7]) = (16000, 20000);
        s.active_stage = s.active_stage.min(stages);
        for d in s.dpi.iter_mut() {
            let v = (*d).clamp(c.dpi_min, c.dpi_max.max(c.dpi_min));
            // the nearest valid value at or below v
            *d = (c.dpi_min..=v).rev().find(|&x| dpi_valid(c, c.dpi_ranges, c.dpi_max, x)).unwrap_or(c.dpi_min);
        }
        s.dpi[stages as usize..].fill(0);
        if !c.rates_hz.is_empty() {
            s.rate_idx = c.rates_hz.iter().position(|&r| r == 1000).unwrap_or(c.rates_hz.len() - 1) as u8 + 1;
        }
        s.debounce_ms = s.debounce_ms.min(c.debounce_max);
        if let Some(&d) = c.debounce_opts.iter().rev().find(|&&d| d <= s.debounce_ms).or(c.debounce_opts.first()) {
            s.debounce_ms = d;
        }
        let start = |x: &Extra| match x.options.first() {
            Some((v, _)) => *v,
            // a slider: 0, or as near as it goes
            None => slider(x.key).map_or(0, |s| 0.clamp(s.min, s.max) as u16),
        };
        s.extras = c.extras.iter().map(|x| (x.key.to_string(), start(x))).collect();
        Some(s)
    }

    /// Writes app/src/mock-caps.json for the window preview (`?mouse=<id>`), so the mock always matches Rust.
    /// Run: cargo test export_mock_caps -- --ignored
    #[test]
    #[ignore]
    fn export_mock_caps() {
        // after the drivers: the caps a driver takes once it knows the model (`model`: its name; same id as its driver's row)
        let variants = fantech::model_caps().into_iter().map(|(name, c)| (c, Some(name)));
        let rows: Vec<_> = caps_all()
            .into_iter()
            .map(|c| (c, None))
            .chain(variants)
            .chain(ajazz_yjx::model_caps().into_iter().map(|(name, c)| (c, Some(name))))
            .chain(logitech::stored_caps().into_iter().map(|(name, c)| (c, Some(name))))
            .chain([(compx_brands::a9_air_plus_caps(), Some("ATK A9 Air +"))])
            .map(|(c, model): (&Caps, Option<&str>)| {
                let s = sample_settings(c);
                if let Some(s) = &s {
                    check_settings(c, c.dpi_max, s, s).unwrap_or_else(|e| panic!("{}: {e}", c.id));
                }
                serde_json::json!({ "caps": c, "sample_settings": s, "hidden": HIDDEN.contains(&c.id), "model": model })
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
    fn what_is_stored_comes_with_the_permanent_save() {
        for c in caps_all() {
            assert!(c.onboard.save_permanent || !(c.onboard.stages_on_save || c.onboard.buttons_on_save), "{}", c.id);
        }
        for (name, c) in logitech::stored_caps() {
            let o = &c.onboard;
            assert!(o.save_permanent && o.stages_on_save && o.buttons_on_save && !c.verified, "{name}");
            assert_eq!((o.light_on_save, o.light_names.len()), (o.lighting.is_some(), if o.light_on_save { 2 } else { 0 }), "{name}");
        }
    }

    #[test]
    fn read_only_caps_offer_nothing_to_write() {
        let ids: Vec<_> = caps_all().into_iter().filter(|c| c.onboard.read_only).collect();
        assert!(ids.iter().any(|c| c.id == "rapoo-vt9") && ids.iter().any(|c| c.id == "angry-miao-am35"));
        for c in ids {
            assert!(c.settings && c.onboard.dpi_readonly && !c.buttons && !c.macros && !c.reset && !c.onboard.save_permanent, "{}", c.id);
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

    /// Lists every USB id more than one caps claims (run with --ignored --nocapture).
    /// Every hidden id is a real driver, marked hidden in the list; the others are not.
    #[test]
    fn hidden_drivers_are_marked() {
        for id in HIDDEN {
            assert!(caps_all().iter().any(|c| c.id == *id), "{id}");
        }
        for m in supported() {
            assert_eq!(m.hidden, HIDDEN.contains(&m.driver), "{}", m.driver);
        }
        assert!(supported().iter().any(|m| m.driver == "aero" && m.hidden));
    }

    #[test]
    #[ignore]
    fn list_shared_usb_ids() {
        let mut by: std::collections::BTreeMap<(u16, u16), std::collections::BTreeSet<&str>> = Default::default();
        for c in caps_all() {
            for id in c.usb_ids {
                by.entry(*id).or_default().insert(c.id);
            }
        }
        for ((v, p), ids) in by.iter().filter(|(_, ids)| ids.len() > 1) {
            println!("SHARED {v:04X}:{p:04X} {ids:?}");
        }
    }

    /// The diagnostic lists a dongle with a mouse and vendor collections and skips a keyboard and an audio device.
    #[test]
    fn a_mouse_or_vendor_device_is_worth_listing_not_keyboards() {
        use crate::hid::Collection as C;
        let col = |page, usage, i, o, f| C { page, usage, in_len: i, out_len: o, feature_len: f };
        let dongle = SeenDevice {
            vid: 0x373B,
            pid: 0x1293,
            name: "USB Receiver".into(),
            collections: vec![(Some(0), col(1, 2, 8, 0, 0)), (Some(1), col(1, 6, 9, 2, 0)), (Some(2), col(0xFF05, 1, 65, 65, 65))],
        };
        let keyboard = SeenDevice { vid: 0x3151, pid: 0x4015, name: "KB".into(), collections: vec![(Some(0), col(1, 6, 9, 2, 0)), (Some(1), col(0xFF00, 1, 65, 65, 65))] };
        let audio = SeenDevice { vid: 0x0D8C, pid: 1, name: "Headset".into(), collections: vec![(Some(3), col(0xB, 1, 4, 4, 0))] };
        assert!(worth_listing(&dongle) && !worth_listing(&keyboard) && !worth_listing(&audio));
        let t = device_lines(&dongle, "");
        assert!(t.contains("373B:1293  USB Receiver"));
        assert!(t.contains("MI_02  page 0xFF05 usage 0x0001  in 65 out 65 feature 65"));
        assert!(t.contains("MI_00  page 0x0001 usage 0x0002"));
    }

    /// Unlisted ids are probed only with a mouse collection.
    #[test]
    fn mouse_like_descriptors() {
        use crate::hid::Collection as C;
        let col = |page, usage| C { page, usage, in_len: 64, out_len: 64, feature_len: 0 };
        let dongle = [col(1, 2), col(1, 6), col(0xFF00, 1)];
        let board = [col(1, 6), col(0xFF1C, 0x92)];
        let phone = [col(0xFF00, 1), col(0xFF05, 1)];
        assert!(family_may_ask(&dongle, 0xFF00) && !family_may_ask(&dongle, 0xFF02));
        assert!(!family_may_ask(&[col(1, 6), col(0xFF00, 1)], 0xFF00));
        assert_eq!(after_rollback("x, dikembalikan".into(), true), "x, dikembalikan");
        assert!(after_rollback("x, dikembalikan".into(), false).starts_with("x; setting lama gagal"));
        assert!(mouse_like(&dongle));
        assert!(!mouse_like(&board));
        assert!(!mouse_like(&phone));
    }
}
