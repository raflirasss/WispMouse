//! Small JSON preferences file in the app config dir.

use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::protocol::{Button, Settings};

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
    /// "● AUTO" badge in the screen corner while the software autoclicker runs.
    pub ac_indicator: bool,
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
    /// Polling index to put back after the saver lowered it (kept across restarts).
    pub saver_restore: Option<u8>,
    /// Settings + buttons from before a per-app rule preset was applied (kept across restarts, so quitting
    /// while a game is in front still gets them back on the next start).
    pub rule_restore: Option<(Settings, [Button; 8])>,
    /// Caps id of the mouse `rule_restore` was read from ("" = the old Spirit-only app).
    pub rule_restore_driver: String,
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
            unplug_remind: true,
            unplug_after_h: 2,
            weekly: true,
            weekly_shown: String::new(),
            undo_keep: 30,
            presets: vec![],
            rules: vec![],
            saver: true,
            saver_restore: None,
            rule_restore: None,
            rule_restore_driver: String::new(),
            remind: true,
            remind_at: 21 * 60,
            stats: true,
            autoclick: Default::default(),
            onboard: None,
            macros: Vec::new(),
        }
    }
}

pub struct Store {
    path: PathBuf,
    inner: Mutex<Prefs>,
}

impl Store {
    pub fn load(path: PathBuf) -> Self {
        let prefs = match std::fs::read_to_string(&path) {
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

    #[test]
    fn old_files_load_without_driver() {
        let s = crate::protocol::DEFAULT_SETTINGS;
        let b = crate::protocol::DEFAULT_BUTTONS;
        let old = serde_json::json!({ "presets": [{ "name": "a", "settings": s, "buttons": b }], "rule_restore": [s, b] });
        let p: Prefs = serde_json::from_value(old).unwrap();
        assert_eq!((p.presets[0].driver.as_str(), p.rule_restore_driver.as_str()), ("", ""));
        assert!(p.rule_restore.is_some());
    }
}
