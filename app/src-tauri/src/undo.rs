//! What the mouse had before each write, newest first, so any change can be put back.
//! Kept in a small JSON file so it survives restarts.

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::protocol::{Button, Light, Settings};

/// Default number of entries kept; Settings can choose 10, 20, 30 or 50 (older ones are dropped).
pub const KEEP: usize = 30;
pub const KEEP_CHOICES: [usize; 4] = [10, 20, 30, 50];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Snap {
    /// unix seconds
    pub t: u64,
    pub settings: Settings,
    pub buttons: [Button; 8],
    /// Caps id of the mouse it was read from ("" = the old Spirit-only app).
    #[serde(default)]
    pub driver: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<Light>,
    /// Model name ("" = stored before 1.0.11): one driver can have several mice connected.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub model: String,
    /// Onboard profile it was read from (None = the mouse has none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<u8>,
    /// As `prefs::Preset::own_buttons`.
    #[serde(default)]
    pub own_buttons: bool,
    /// As `prefs::Preset::rate_hz`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate_hz: Option<u16>,
    /// As `prefs::Preset::own_rate`.
    #[serde(default)]
    pub own_rate: bool,
}

impl Snap {
    pub fn stored_hz(&self) -> Option<crate::driver::StoredHz> {
        self.rate_hz.map(|hz| crate::driver::StoredHz { hz, exact: self.own_rate })
    }
}

pub struct Undo {
    path: PathBuf,
    inner: Mutex<Vec<Snap>>,
    keep: AtomicUsize,
}

impl Undo {
    pub fn load(path: PathBuf) -> Self {
        let mut v: Vec<Snap> = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        for s in &mut v {
            s.buttons = crate::driver::loaded_buttons(&s.driver, s.own_buttons, s.buttons);
            s.settings.debounce_ms = crate::driver::loaded_debounce(&s.driver, s.own_buttons, s.settings.debounce_ms);
            (s.settings.rate_idx, s.rate_hz) = crate::driver::loaded_rate(&s.driver, s.settings.rate_idx, s.rate_hz);
        }
        Undo { path, inner: Mutex::new(v), keep: AtomicUsize::new(KEEP) }
    }

    /// `rate_hz`: the polling of `settings` in Hz, from the mouse's own list.
    pub fn push(&self, settings: Settings, rate_hz: Option<u16>, buttons: [Button; 8], light: Option<Light>, profile: Option<u8>, driver: &str, model: &str) {
        let mut v = self.inner.lock().unwrap();
        let s = Snap { t: crate::history::now(), settings, buttons, driver: driver.into(), model: model.into(), light, profile, own_buttons: true, rate_hz, own_rate: true };
        if push_into(&mut v, s, self.keep.load(Ordering::Relaxed)) {
            crate::prefs::save(&self.path, &*v);
        }
    }

    /// How many entries to keep; extra old ones are dropped right away (newest stay).
    pub fn set_keep(&self, n: usize) {
        let n = if KEEP_CHOICES.contains(&n) { n } else { KEEP };
        self.keep.store(n, Ordering::Relaxed);
        let mut v = self.inner.lock().unwrap();
        if v.len() > n {
            v.truncate(n);
            crate::prefs::save(&self.path, &*v);
        }
    }

    /// "Clear": forget every entry (the mouse itself is not touched).
    pub fn clear(&self) {
        let mut v = self.inner.lock().unwrap();
        v.clear();
        crate::prefs::save(&self.path, &*v);
    }

    pub fn list(&self) -> Vec<Snap> {
        self.inner.lock().unwrap().clone()
    }

    pub fn get(&self, i: usize) -> Option<Snap> {
        self.inner.lock().unwrap().get(i).cloned()
    }
}

/// Newest first; skips an entry equal to the newest one. Returns whether it was added.
fn push_into(v: &mut Vec<Snap>, s: Snap, keep: usize) -> bool {
    if v.first().is_some_and(|f| f.settings == s.settings && f.buttons == s.buttons && f.driver == s.driver && f.model == s.model && f.light == s.light && f.profile == s.profile) {
        return false;
    }
    v.insert(0, s);
    v.truncate(keep);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snap(t: u64, stage: u8) -> Snap {
        Snap {
            t,
            settings: Settings { rate_idx: 4, dpi_count: 6, active_stage: stage, dpi: crate::protocol::stages([400, 800, 1600, 3200, 6400, 12000]), scroll_reversed: false, debounce_ms: 8, extras: Default::default() },
            buttons: [[0x20, 1, 0, 0]; 8],
            driver: "spirit".into(),
            model: String::new(),
            light: None,
            profile: None,
            own_buttons: true,
            rate_hz: None,
            own_rate: true,
        }
    }

    #[test]
    fn newest_first_no_repeats_capped() {
        let mut v = vec![];
        assert!(push_into(&mut v, snap(1, 1), KEEP));
        assert!(!push_into(&mut v, snap(2, 1), KEEP)); // same as newest
        assert!(push_into(&mut v, snap(3, 2), KEEP));
        assert_eq!(v[0].t, 3);
        for i in 0..40 {
            push_into(&mut v, snap(10 + i, (i % 5 + 1) as u8), KEEP);
        }
        assert_eq!(v.len(), KEEP);
        // a smaller limit keeps only the newest
        push_into(&mut v, snap(99, 3), 10);
        assert_eq!((v.len(), v[0].t), (10, 99));
        // same values read from another mouse model are a new entry
        let other = Snap { driver: "iris-v2".into(), ..snap(100, 3) };
        assert!(push_into(&mut v, other, 10));
    }

    #[test]
    fn old_history_loads_without_driver() {
        let old = serde_json::json!([{ "t": 1, "settings": snap(1, 1).settings, "buttons": snap(1, 1).buttons }]);
        let v: Vec<Snap> = serde_json::from_value(old).unwrap();
        assert_eq!(v[0].driver, "");
    }

    #[test]
    fn keep_limit_and_clear() {
        let dir = std::env::temp_dir().join(format!("wispmouse-undo-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let u = Undo::load(dir.join("h.json"));
        for i in 0..25u8 {
            u.push(snap(0, i % 6 + 1).settings, None, [[0x20, i, 0, 0]; 8], None, None, "spirit", "");
        }
        assert_eq!(u.list().len(), 25);
        u.set_keep(10);
        assert_eq!(u.list().len(), 10);
        u.set_keep(7); // not a choice: falls back to the default (30), nothing dropped
        assert_eq!(u.list().len(), 10);
        u.clear();
        assert!(u.list().is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }
}
