//! Reacting to state changes (popup, low-battery warning) and the per-app profile switcher.

use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};

use crate::device::{Cmd, Handle, State, CALL};
use crate::driver::compx::DEB_KEEP;
use crate::i18n::t;
use crate::osd::{self, Kind, Meter, Msg};
use crate::prefs::{Preset, Store};
use crate::protocol::{Button, Light, Settings};

mod fit;
mod observer;
mod reminders;
mod rules;
mod saver;
#[cfg(test)]
mod tests;

pub use fit::*;
pub use observer::*;
pub use reminders::*;
pub use rules::*;
pub use saver::*;

pub fn popup(app: &AppHandle, msg: Msg) {
    let p = app.state::<Store>().get();
    let on = match msg.kind {
        Kind::Full => p.notify_full,
        Kind::Warn => p.notify_low,
        Kind::Charge | Kind::Uncharge => p.osd_charge,
        Kind::Link(_) => p.osd_link,
        _ => p.osd,
    };
    if on {
        osd::show(msg);
    }
}

pub fn find_preset(app: &AppHandle, name: &str) -> Option<Preset> {
    app.state::<Store>().get().presets.into_iter().find(|p| p.name == name)
}

/// Caps id of the connected (or last) mouse, stored with presets, history and the per-app restore.
pub fn driver_id(st: &State) -> String {
    st.caps.as_ref().map_or("", |c| c.id).to_string()
}

/// Driver and model: what belongs to one mouse while two are connected.
pub fn mouse_key(st: &State) -> String {
    format!("{}/{}", driver_id(st), st.model_name())
}
