//! Small JSON preferences file in the app config dir.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::protocol::{Button, Light, Settings};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug, Default)]
#[serde(rename_all = "lowercase")]
pub enum TrayShows {
    #[default]
    Battery,
    Stage,
}

/// A named snapshot of the mouse settings + button table.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    pub settings: Settings,
    pub buttons: [Button; 8],
    /// Caps id of the mouse it was saved on ("" = saved by the old Spirit-only app).
    #[serde(default)]
    pub driver: String,
    /// DPI light, when the mouse has one (only put back on the same model).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<Light>,
    /// `buttons` is what the app knew of that mouse, not a stand-in (missing in old files, see `driver::loaded_buttons`).
    #[serde(default)]
    pub own_buttons: bool,
    /// `settings.rate_idx` in Hz (missing in old files, see `driver::loaded_rate`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_hz: Option<u16>,
    /// `rate_hz` was read from the mouse's own rate list (1.0.8 and newer), see `driver::StoredHz`.
    #[serde(default)]
    pub own_rate: bool,
}

impl Preset {
    pub fn stored_hz(&self) -> Option<crate::driver::StoredHz> {
        self.rate_hz.map(|hz| crate::driver::StoredHz { hz, exact: self.own_rate })
    }
}

/// While `exe` is the foreground app, `preset` is applied.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AppRule {
    pub exe: String,
    pub preset: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Prefs {
    pub tray_shows: TrayShows,
    /// Autostart is switched on once at first run; after that it is the user's choice.
    pub autostart_initialized: bool,
    /// On-screen popup for DPI / polling / preset changes and "charging started".
    pub osd: bool,
    /// short sound with each popup (sound.rs)
    pub osd_sound: bool,
    /// Main switch for every Wispmouse sound (Settings > Sound). Off: no popup sounds and no keep-awake stream;
    /// `osd_sound` keeps its own value for when it is switched back on.
    pub sound_master: bool,
    /// popup sound volume in percent (0..=100)
    pub osd_volume: u8,
    /// Popup colours from the window's theme (`set_osd_look`), kept so a popup shown before the window opens uses them.
    /// Its own key since 1.0.9: the old "osd_look" holds the look of a theme nobody has any more (every window moved to
    /// "wispmouse"), so it is not read.
    #[serde(rename = "osd_look_2")]
    pub osd_look: Option<crate::osd::OsdLook>,
    /// Download a new version in the background and install it at the next start (off: only tell, download on click).
    pub auto_update: bool,
    /// One popup per new version when it is ready (or found, with `auto_update` off).
    pub update_popup: bool,
    /// Hours between update checks: one of `update::INTERVALS_H` (0 = only "Check now").
    pub update_every_h: u8,
    /// The version the update popup was last shown for (once per version).
    pub update_seen: String,
    /// "id" or "en", for the tray and popups (the window keeps its own copy)
    pub lang: String,
    /// Popup when the battery reaches 100 % while charging.
    pub notify_full: bool,
    /// Popup when the battery drops to `low_at`.
    pub notify_low: bool,
    /// Low battery thresholds, high then low (0 = second one off). Default 20 % and 10 %.
    pub low_at: [u8; 2],
    /// "Charged" popup at this level (100 = full; lower, e.g. 80, for people who unplug early to spare the battery).
    pub full_at: u8,
    /// Repeat the low warning every N minutes while at or below the lowest threshold and not charging (0 = off).
    pub crit_repeat: u8,
    /// Popups for charging started / stopped, and for the dongle / cable plugged in or out.
    pub osd_charge: bool,
    pub osd_link: bool,
    /// Where the popup shows: one of `osd::POSITIONS` ("bottom" = bottom centre; old "corner" = bottom right).
    pub osd_pos: String,
    /// How long it stays: "short", "normal" or "long".
    pub osd_time: String,
    /// Look of the popup: "mini", "normal", "large" or "detail" (adds a line: stage + polling, time left, ...).
    pub osd_style: String,
    /// Popup opacity in percent (40..=100).
    pub osd_opacity: u8,
    /// AUTO badge on the screen while the software autoclicker runs, and where: one of `osd::POSITIONS`. The popup goes
    /// first: on the same spot the badge moves over (indicator.rs).
    pub ac_indicator: bool,
    pub ac_badge_pos: String,
    /// Remind to take the mouse off the dock after it sat at 100 % for `unplug_after_h` hours (battery care).
    pub unplug_remind: bool,
    pub unplug_after_h: u8,
    /// Monday popup with last week's clicks and distance.
    pub weekly: bool,
    /// Date (YYYY-MM-DD) of the Monday whose summary was already shown.
    pub weekly_shown: String,
    /// Settings history: how many entries to keep (10 / 20 / 30 / 50).
    pub undo_keep: u8,
    pub presets: Vec<Preset>,
    pub rules: Vec<AppRule>,
    /// Battery saver: at 20 % polling drops from 1000 to 500 Hz, back when charging.
    pub saver: bool,
    /// Polling index to put back after the saver lowered it (kept across restarts). Until 1.0.10 for whichever mouse was
    /// connected; now per mouse in `saver_restores` (`watch::mouse_key`).
    pub saver_restore: Option<u8>,
    pub saver_restores: std::collections::BTreeMap<String, u8>,
    /// The mouse picked in the window while more than one was connected.
    pub mouse: Option<crate::device::Choice>,
    /// Settings + buttons from before a per-app rule preset was applied (kept across restarts, so quitting
    /// while a game is in front still gets them back on the next start).
    pub rule_restore: Option<(Settings, [Button; 8])>,
    /// Caps id of the mouse `rule_restore` was read from ("" = the old Spirit-only app).
    pub rule_restore_driver: String,
    /// Its DPI light, and the onboard profile it belongs to.
    pub rule_restore_light: Option<Light>,
    pub rule_restore_profile: Option<u8>,
    /// As `Preset::own_buttons`.
    pub rule_restore_own: bool,
    /// As `Preset::rate_hz`.
    pub rule_restore_hz: Option<u16>,
    /// As `Preset::own_rate`.
    pub rule_restore_own_rate: bool,
    /// Evening reminder to charge when the battery is low.
    pub remind: bool,
    /// Reminder time, minutes since midnight.
    pub remind_at: u16,
    /// Count clicks and distance of the Spirit (Raw Input, local only).
    pub stats: bool,
    /// Software autoclicker settings.
    pub autoclick: crate::autoclick::Config,
    /// Onboard autoclicker last saved to the mouse (for the window to show it).
    pub onboard: Option<Onboard>,
    /// Macros last saved to the mouse, slots 1..9 (the mouse can't be read back, so this is the only copy).
    pub macros: Vec<Option<Macro>>,
    /// The same for other mice, by caps id (`macros` is the Spirit's).
    pub macros_by: std::collections::BTreeMap<String, Vec<Option<Macro>>>,
    /// Macro slots the user agreed to overwrite, by caps id: for mice whose old macros cannot be read (`macro_readable`).
    pub macro_slots_ok: std::collections::BTreeMap<String, Vec<u8>>,
    /// Macros this PC plays itself, for any mouse.
    pub pc_macros: crate::pcmacro::Config,
}

impl Prefs {
    /// Brings setups read from a file up to date: stand-in buttons, and the polling index of a list that changed since.
    pub fn update_loaded(&mut self) {
        for p in &mut self.presets {
            p.buttons = crate::driver::loaded_buttons(&p.driver, p.own_buttons, p.buttons);
            p.settings.debounce_ms = crate::driver::loaded_debounce(&p.driver, p.own_buttons, p.settings.debounce_ms);
            (p.settings.rate_idx, p.rate_hz) = crate::driver::loaded_rate(&p.driver, p.settings.rate_idx, p.rate_hz);
        }
        if let Some((s, b)) = &mut self.rule_restore {
            s.debounce_ms = crate::driver::loaded_debounce(&self.rule_restore_driver, self.rule_restore_own, s.debounce_ms);
            (s.rate_idx, self.rule_restore_hz) = crate::driver::loaded_rate(&self.rule_restore_driver, s.rate_idx, self.rule_restore_hz);
            *b = crate::driver::loaded_buttons(&self.rule_restore_driver, self.rule_restore_own, *b);
        }
    }

    /// Macros saved to the mouse with caps id `driver` ("" = no mouse yet: the Spirit's).
    pub fn macros_of(&self, driver: &str) -> &[Option<Macro>] {
        if driver.is_empty() || driver == "spirit" {
            &self.macros
        } else {
            self.macros_by.get(driver).map_or(&[], |v| v.as_slice())
        }
    }
    /// Macro slots of `driver` Wispmouse may write without asking. The Spirit's are all its own: that mouse was always
    /// used this way, before there was a question.
    pub fn slots_ok(&self, driver: &str) -> Vec<u8> {
        if driver.is_empty() || driver == "spirit" {
            (0..crate::protocol::MACRO_SLOTS as u8).collect()
        } else {
            self.macro_slots_ok.get(driver).cloned().unwrap_or_default()
        }
    }
    pub fn approve_slots(&mut self, driver: &str, slots: &[u8]) {
        let v = self.macro_slots_ok.entry(driver.into()).or_default();
        v.extend(slots);
        v.sort_unstable();
        v.dedup();
    }
    pub fn set_macros(&mut self, driver: &str, macros: Vec<Option<Macro>>) {
        if driver.is_empty() || driver == "spirit" {
            self.macros = macros;
        } else {
            self.macros_by.insert(driver.into(), macros);
        }
    }
}

/// A user macro in one onboard slot.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Macro {
    pub name: String,
    pub events: Vec<crate::protocol::MacroEvent>,
}

/// Onboard autoclicker: macro slot 10 bound to a mouse button.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Onboard {
    /// button slot (1 right, 2 middle, 3 back, 4 forward)
    pub button: usize,
    /// 1 left, 2 right, 4 middle
    pub click: u8,
    pub period_ms: u16,
    pub hold: bool,
}

impl Default for Prefs {
    fn default() -> Self {
        Prefs {
            tray_shows: TrayShows::Battery,
            autostart_initialized: false,
            osd: true,
            osd_sound: true,
            sound_master: true,
            osd_volume: 100,
            osd_look: None,
            auto_update: true,
            update_popup: true,
            update_every_h: 1,
            update_seen: String::new(),
            lang: "en".into(),
            notify_full: true,
            notify_low: true,
            low_at: [20, 10],
            full_at: 100,
            crit_repeat: 10,
            osd_charge: true,
            osd_link: true,
            osd_pos: "bottom".into(),
            osd_time: "normal".into(),
            osd_style: "normal".into(),
            osd_opacity: 96,
            ac_indicator: true,
            ac_badge_pos: "top-right".into(),
            unplug_remind: true,
            unplug_after_h: 2,
            weekly: true,
            weekly_shown: String::new(),
            undo_keep: 30,
            presets: vec![],
            rules: vec![],
            saver: true,
            saver_restore: None,
            saver_restores: Default::default(),
            mouse: None,
            rule_restore: None,
            rule_restore_driver: String::new(),
            rule_restore_light: None,
            rule_restore_profile: None,
            rule_restore_own: false,
            rule_restore_hz: None,
            rule_restore_own_rate: false,
            remind: true,
            remind_at: 21 * 60,
            stats: true,
            autoclick: Default::default(),
            onboard: None,
            macros: Vec::new(),
            macros_by: Default::default(),
            macro_slots_ok: Default::default(),
            pc_macros: Default::default(),
        }
    }
}

pub struct Store {
    path: PathBuf,
    inner: Mutex<Prefs>,
}

impl Store {
    pub fn load(path: PathBuf) -> Self {
        let mut prefs: Prefs = match std::fs::read_to_string(&path) {
            Ok(s) => serde_json::from_str(&s).unwrap_or_else(|e| {
                // keep the unreadable file (presets, rules, the only copy of the macros) before
                // the next save overwrites it with defaults
                let bad = path.with_extension(format!("json.bad-{}", crate::history::now()));
                eprintln!("prefs.json unreadable ({e}), kept as {}", bad.display());
                let _ = std::fs::copy(&path, &bad);
                Prefs::default()
            }),
            Err(_) => Prefs::default(),
        };
        prefs.update_loaded();
        Store { path, inner: Mutex::new(prefs) }
    }

    pub fn get(&self) -> Prefs {
        self.inner.lock().unwrap().clone()
    }

    pub fn update(&self, f: impl FnOnce(&mut Prefs)) {
        let mut p = self.inner.lock().unwrap();
        f(&mut p);
        save(&self.path, &*p);
    }
}

pub fn save<T: Serialize>(path: &std::path::Path, value: &T) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(s) = serde_json::to_string_pretty(value) {
        // write, flush to disk, then rename, so a crash or power cut never leaves a broken file
        let tmp = path.with_extension("tmp");
        let written = std::fs::File::create(&tmp).and_then(|mut f| {
            std::io::Write::write_all(&mut f, s.as_bytes())?;
            f.sync_all()
        });
        if written.is_ok() {
            let _ = std::fs::rename(&tmp, path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unreadable_file_is_kept() {
        let dir = std::env::temp_dir().join(format!("wisp-prefs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("prefs.json");
        std::fs::write(&path, "{\"presets\": [{\"name\": 1}]}").unwrap();
        let s = Store::load(path.clone());
        assert!(s.get().presets.is_empty()); // defaults
        s.update(|p| p.osd = false); // the save that used to wipe the only copy
        let kept: Vec<_> = std::fs::read_dir(&dir).unwrap().filter_map(|e| e.ok()).map(|e| e.file_name().into_string().unwrap()).collect();
        let bad = kept.iter().find(|n| n.starts_with("prefs.json.bad-")).expect("backup");
        assert_eq!(std::fs::read_to_string(dir.join(bad)).unwrap(), "{\"presets\": [{\"name\": 1}]}");
        assert!(!Store::load(path).get().osd); // the new file is valid
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The popup look saved by 1.0.8 is dropped, one saved now stays.
    #[test]
    fn old_popup_look_is_dropped_once() {
        let c = "#101010";
        let look = serde_json::json!({ "bg": c, "edge": c, "dim": c, "muted": c, "text": c, "accent": c, "red": c, "cyan": c, "amber": c, "light": false });
        let mut p: Prefs = serde_json::from_value(serde_json::json!({ "osd_look": look, "osd_volume": 40 })).unwrap();
        assert!(p.osd_look.is_none() && p.osd_volume == 40);
        p.osd_look = Some(serde_json::from_value(look).unwrap());
        let again: Prefs = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
        assert_eq!(again.osd_look, p.osd_look);
    }

    #[test]
    fn old_files_load_without_driver() {
        let s = crate::protocol::DEFAULT_SETTINGS;
        let b = crate::protocol::DEFAULT_BUTTONS;
        let old = serde_json::json!({ "presets": [{ "name": "a", "settings": s, "buttons": b }], "rule_restore": [s, b] });
        let p: Prefs = serde_json::from_value(old).unwrap();
        assert_eq!((p.presets[0].driver.as_str(), p.rule_restore_driver.as_str()), ("", ""));
        assert!(p.rule_restore.is_some());
    }

    /// Old presets of a mouse whose buttons could not be read then: the stock layout in them is not written now.
    /// Razer's list was 125/250/500/1000 and is 125/500/1000/2000/4000 now: a preset keeps its Hz, not its index.
    #[test]
    fn polling_survives_a_changed_rate_list() {
        let (d, b) = (crate::protocol::DEFAULT_SETTINGS, crate::protocol::DEFAULT_BUTTONS);
        let p = |driver: &str, idx: u8, hz: Option<u16>| {
            let mut v = serde_json::json!({ "name": "p", "settings": Settings { rate_idx: idx, ..d.clone() }, "buttons": b, "driver": driver });
            if let Some(hz) = hz {
                v["rate_hz"] = hz.into();
            }
            v
        };
        let f = serde_json::json!({ "presets": [
            p("razer", 1, None), p("razer", 2, None), p("razer", 3, None), p("razer", 4, None), p("razer", 0, None), // old files
            p("razer", 4, Some(2000)), p("razer", 2, Some(1000)), // with a Hz nothing moves
            p("spirit", 3, None), p("", 4, None), p("atk-3395", 4, None), p("gone", 2, None),
        ], "rule_restore": [Settings { rate_idx: 4, ..d.clone() }, b], "rule_restore_driver": "razer" });
        let mut x: Prefs = serde_json::from_value(f).unwrap();
        x.update_loaded();
        let got = |x: &Prefs| x.presets.iter().map(|p| (p.settings.rate_idx, p.rate_hz)).collect::<Vec<_>>();
        // 250 Hz is gone: 0 = keep what the mouse has
        let want = vec![
            (1, Some(125)), (0, Some(250)), (2, Some(500)), (3, Some(1000)), (0, None),
            (4, Some(2000)), (2, Some(1000)),
            (3, Some(500)), (4, Some(1000)), (4, Some(1000)), (2, None),
        ];
        assert_eq!(got(&x), want);
        assert_eq!((x.rule_restore.as_ref().unwrap().0.rate_idx, x.rule_restore_hz), (3, Some(1000)));
        // saved and loaded again: nothing moves a second time
        let mut y: Prefs = serde_json::from_value(serde_json::to_value(&x).unwrap()).unwrap();
        y.update_loaded();
        assert_eq!((got(&y), y.rule_restore_hz), (want, Some(1000)));
    }

    /// Noir M1 files from before its debounce was read hold 0 as a stand-in.
    #[test]
    fn old_noir_m1_debounce_is_not_written() {
        let s = Settings { debounce_ms: 0, ..crate::protocol::DEFAULT_SETTINGS };
        let b = crate::protocol::DEFAULT_BUTTONS;
        let p = |driver: &str, own: bool| serde_json::json!({ "name": "p", "settings": s, "buttons": b, "driver": driver, "own_buttons": own });
        let f = serde_json::json!({ "presets": [p("noir-m1nex", false), p("noir-m1lite", false), p("noir-m1nex", true), p("atk-3395", false)],
                                    "rule_restore": [s, b], "rule_restore_driver": "noir-m1lite" });
        let mut x: Prefs = serde_json::from_value(f).unwrap();
        x.update_loaded();
        x.update_loaded();
        let got: Vec<_> = x.presets.iter().map(|p| p.settings.debounce_ms).collect();
        assert_eq!(got, [255, 255, 0, 0]);
        assert_eq!(x.rule_restore.unwrap().0.debounce_ms, 255);
    }

    #[test]
    fn old_stand_in_buttons_are_dropped() {
        use crate::driver::UNKNOWN_BUTTON;
        let (s, b) = (crate::protocol::DEFAULT_SETTINGS, crate::protocol::DEFAULT_BUTTONS);
        let p = |driver: &str, own: Option<bool>| {
            let mut v = serde_json::json!({ "name": driver, "settings": s, "buttons": b, "driver": driver });
            if let Some(o) = own {
                v["own_buttons"] = o.into();
            }
            v
        };
        let f = serde_json::json!({ "presets": [p("", None), p("spirit", None), p("iris-v2", None), p("iris-v2", Some(true))],
                                    "rule_restore": [s, b], "rule_restore_driver": "iris-v2" });
        let mut x: Prefs = serde_json::from_value(f).unwrap();
        x.update_loaded();
        let got: Vec<_> = x.presets.iter().map(|p| p.buttons).collect();
        assert_eq!(got, [b, b, [UNKNOWN_BUTTON; 8], b]);
        assert_eq!(x.rule_restore.unwrap().1, [UNKNOWN_BUTTON; 8]);
    }
}
