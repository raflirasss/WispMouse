//! What is known about the mouse, as the window, tray and popups see it.

use super::*;

#[derive(Serialize, Clone, Debug, Default)]
pub struct State {
    /// The config interface (dongle or cable) is present.
    pub connected: bool,
    /// The mouse itself answered the last request (false when asleep / out of range).
    pub responding: bool,
    pub mode: Option<String>,
    /// The USB cable to the PC is plugged in (wired interface present), so the mouse is charging.
    pub cable: bool,
    pub firmware: Option<Firmware>,
    pub battery: Option<Battery>,
    pub settings: Option<Settings>,
    pub buttons: Option<[Button; 8]>,
    /// The mouse's official app is running: we stay off the device to avoid interleaved frames.
    pub official_app: bool,
    pub error: Option<String>,
    /// What the connected (or last connected) mouse supports; None before any mouse was seen.
    pub caps: Option<Caps>,
    /// What this mouse takes right now when it is narrower than caps (model, cable vs dongle, read from the mouse).
    /// Set by the driver; cleared before each connect.
    pub limits: Option<driver::Limits>,
    /// The mouse has no battery reading at all (wired-only model): the window hides the battery readout.
    pub battery_none: bool,
    /// DPI light (`Caps.onboard.lighting`); None = not read or no such control.
    pub light: Option<Light>,
    /// Active onboard profile, 1-based (`Caps.onboard.profiles`).
    pub profile: Option<u8>,
    /// The mouse runs settings that are not in that profile: switching to another one loses them. Only from drivers
    /// that can tell.
    pub unsaved: bool,
    /// The stored profile of a mouse with `Onboard::buttons_on_save`.
    pub stored: Option<driver::Stored>,
    /// The mouse came in by its protocol family and its model is not in the driver's list: only basic settings.
    pub unknown_model: bool,
    /// Windows does not run this mouse's own keyboard (`hid::keyboard_blocked`): its key macros type nothing.
    pub keys_blocked: bool,
    /// The mice to choose from; empty while there is only one (`device/mice.rs`).
    pub mice: Vec<Mouse>,
    /// Counts up when another of them is taken into use: two mice can have the same driver and model.
    pub switches: u32,
}

impl State {
    /// Polling rates of the mouse (empty when unknown or not adjustable).
    pub fn rates(&self) -> &'static [u16] {
        self.caps.as_ref().map(|c| c.rates_hz).unwrap_or(&[])
    }
    /// Current polling rate in Hz (`rate_idx` is a 1-based index into the mouse's rate list).
    pub fn rate_hz(&self) -> Option<u16> {
        self.hz_of(self.settings.as_ref()?.rate_idx)
    }
    /// `rate_idx` of a setup of this mouse in Hz: its caps in use, whose list can differ from the driver's static one.
    pub fn hz_of(&self, rate_idx: u8) -> Option<u16> {
        self.rates().get((rate_idx as usize).checked_sub(1)?).copied()
    }
    /// The polling can be changed at once; else it waits for the permanent save (`Onboard::rate_on_save`).
    pub fn rate_live(&self) -> bool {
        !self.caps.as_ref().is_some_and(|c| c.onboard.rate_on_save)
    }
    /// 1-based rate index of `hz`, if the mouse has it.
    pub fn rate_idx_of(&self, hz: u16) -> Option<u8> {
        self.rates().iter().position(|&r| r == hz).map(|i| i as u8 + 1)
    }
    /// Button slots this mouse lets the user change (`limits.remappable`, else its caps).
    pub fn remappable(&self) -> Vec<usize> {
        let all = self.caps.as_ref().map_or(&[][..], |c| c.onboard.remappable);
        let only = self.limits.as_ref().and_then(|l| l.remappable.as_ref());
        all.iter().copied().filter(|i| only.is_none_or(|o| o.contains(i))).collect()
    }
    /// `hz` is one of the mouse's rates and this connection takes it (`limits.rates_hz`, e.g. a cable that stays at
    /// 1000 Hz); the same rule as `rateOk` in the window.
    pub fn rate_ok(&self, hz: u16) -> bool {
        self.rates().contains(&hz) && self.limits.as_ref().and_then(|l| l.rates_hz.as_ref()).is_none_or(|r| r.contains(&hz))
    }
    /// The mouse charges: its own flag, or the USB cable is in and it has a battery. Drivers decode the flag where
    /// the mouse sends one; this covers those that only know the cable. Every reader (popups, tray, history, the
    /// fast battery poll) uses this, not `battery.charging`.
    pub fn charging(&self) -> bool {
        self.battery.as_ref().is_some_and(|b| b.charging) || (self.cable && self.battery.is_some() && !self.battery_none)
    }
    /// Active stage clamped to the stage count (1-based), for indexing `dpi`.
    pub fn stage_index(s: &Settings) -> usize {
        s.active_stage.clamp(1, s.dpi_count.clamp(1, s.dpi.len() as u8)) as usize - 1
    }
    /// Name to show for the mouse: the model when known, else the driver's generic name. Several drivers leave
    /// `Firmware.model` empty when the mouse does not tell it.
    pub fn model_name(&self) -> &str {
        match (self.firmware.as_ref().map(|f| f.model.trim()).filter(|m| !m.is_empty()), &self.caps) {
            (Some(m), _) => m,
            (None, Some(c)) => c.name,
            (None, None) => "Mouse",
        }
    }
    /// Highest DPI the mouse told; None = not told (drivers put 0 in `Firmware.max_dpi`), then the caps' limit counts.
    pub fn told_max_dpi(&self) -> Option<u16> {
        self.firmware.as_ref().map(|f| f.max_dpi).filter(|&d| d > 0)
    }
    /// Switch to `caps`; the readings of another mouse are dropped, they do not belong to this one. `new`: those the
    /// driver has just put here for the mouse it opened.
    pub(super) fn set_caps(&mut self, caps: &Caps, new: driver::Readings) {
        fn keep<T>(v: &mut Option<T>, new: bool) {
            if !new {
                *v = None;
            }
        }
        // the same mouse on a new connection too: with the old settings here it would count as read (`needs_probe`), and
        // they would stay in the window until the app is started again
        keep(&mut self.settings, new.settings);
        if self.caps.as_ref().map(|c| c.id) != Some(caps.id) {
            keep(&mut self.firmware, new.firmware);
            keep(&mut self.buttons, new.buttons);
            keep(&mut self.stored, new.stored);
            keep(&mut self.battery, new.battery);
            keep(&mut self.light, new.light);
            keep(&mut self.profile, new.profile);
            self.unsaved = false;
        }
        self.caps = Some(caps.clone());
    }
}
