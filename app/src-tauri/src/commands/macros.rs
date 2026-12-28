//! Macros in the mouse: which slots may be written, and binding a macro to a button.

use tauri::{AppHandle, Manager};

use super::blocking;
use super::mouse::need;
use super::settings::{prefs_view, PrefsView};
use crate::device::{self, Cmd, Handle};
use crate::prefs::{self, Store};
use crate::protocol::{self, Button};
use crate::{driver, pcmacro};

/// Macro slot used by the onboard autoclicker (the last of the 10).
pub const ONBOARD_SLOT: u8 = 9;

pub const DEFAULT_ACTIONS: [Button; 8] = protocol::DEFAULT_BUTTONS;

/// Saving macros: small pieces, each read back (and the first time a copy of what the mouse had).
const MACRO_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

/// Every slot to send: the user macros, and the onboard autoclicker in slot 10 (Spirit: the mouse only takes the whole
/// pool, so saving one never wipes the other). Only a mouse with that autoclicker gives up slot 10 for it.
fn pool_slots(c: &driver::Caps, macros: &[Option<prefs::Macro>], onboard: Option<&prefs::Onboard>) -> Vec<Option<prefs::Macro>> {
    let user = if c.onboard_autoclick { ONBOARD_SLOT } else { c.onboard.macro_slots };
    let mut slots: Vec<_> = macros.iter().take(user as usize).cloned().collect();
    if let Some(o) = onboard.filter(|_| c.onboard_autoclick) {
        slots.resize(ONBOARD_SLOT as usize, None);
        slots.push(Some(prefs::Macro { name: "Autoclicker".into(), events: protocol::autoclick_macro(o.click, o.period_ms) }));
    }
    slots
}

pub fn upload_pool(dev: &Handle, c: &driver::Caps, profile: Option<u8>, macros: &[Option<prefs::Macro>], onboard: Option<&prefs::Onboard>) -> Result<(), String> {
    let slots = pool_slots(c, macros, onboard);
    dev.call_on(profile, MACRO_TIMEOUT, move |r| Cmd::UploadMacro(slots, vec![], r))?;
    Ok(())
}

/// Buttons bound to a macro slot that is now empty go back to their default action.
fn unbind_empty(buttons: &mut [Button; 8], slots: &[usize], filled: impl Fn(u8) -> bool) -> bool {
    let mut changed = false;
    for &i in slots {
        if buttons[i][0] == 0x70 && !filled(buttons[i][1]) {
            buttons[i] = DEFAULT_ACTIONS[i];
            changed = true;
        }
    }
    changed
}

/// Who answers for overwriting macros of a mouse that cannot show what it holds (`Onboard::macro_readable`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Consent {
    /// The window, which has not asked yet: refused, so that it can.
    Ask,
    /// The user said yes: remembered for those slots.
    Given,
    /// Preset, history, app rule: nobody to ask, so such a button stays as the mouse has it.
    Auto,
}

impl Consent {
    pub fn asked(confirmed: Option<bool>) -> Self {
        if confirmed == Some(true) { Consent::Given } else { Consent::Ask }
    }
}

/// Slots among `slots` whose old macro would be lost without the user having agreed. Where one save replaces the whole
/// macro memory, that is every slot.
fn unapproved(c: &driver::Caps, ok: &[u8], slots: &[u8]) -> Vec<u8> {
    if c.onboard.macro_readable || slots.is_empty() {
        return vec![];
    }
    let all: Vec<u8> = (0..c.onboard.macro_slots).collect();
    let touched = if c.onboard.macro_whole_pool { &all } else { slots };
    touched.iter().copied().filter(|s| !ok.contains(s)).collect()
}

/// Macro slots `new` plays on a button where `cur` does not.
fn newly_played(new: &[Button; 8], cur: &[Button; 8]) -> Vec<u8> {
    new.iter().zip(cur).filter(|(n, c)| n != c && n[0] == 0x70).map(|(n, _)| n[1]).collect()
}

/// Applies `how` to a button table that plays macros: the slots to remember as approved, and whether buttons were left
/// as the mouse has them (`Consent::Auto`).
fn consent(c: &driver::Caps, ok: &[u8], new: &mut [Button; 8], cur: &[Button; 8], how: Consent) -> Result<(Vec<u8>, bool), String> {
    let missing = unapproved(c, ok, &newly_played(new, cur));
    match how {
        _ if missing.is_empty() => Ok((vec![], false)),
        Consent::Given => Ok((missing, false)),
        Consent::Ask => Err(overwrite_msg(&missing)),
        Consent::Auto => {
            for (n, cur) in new.iter_mut().zip(cur) {
                if *n != *cur && n[0] == 0x70 && missing.contains(&n[1]) {
                    *n = *cur;
                }
            }
            Ok((vec![], true))
        }
    }
}

fn overwrite_msg(slots: &[u8]) -> String {
    let list: Vec<String> = slots.iter().map(|s| (s + 1).to_string()).collect();
    format!("Macro lama di slot {} tidak bisa dibaca atau dikembalikan. Setujui dulu untuk menimpanya.", list.join(", "))
}

/// Before a button table is written: consent for the macros it plays, then those macros into the mouse. True = some
/// macro buttons were left as they are because nobody agreed to overwrite their slot.
pub fn ready_macros(app: &AppHandle, profile: Option<u8>, buttons: &mut [Button; 8], how: Consent) -> Result<bool, String> {
    let st = app.state::<Handle>().snapshot();
    let (Some(c), Some(cur)) = (st.caps.filter(|c| c.macros), st.buttons) else { return Ok(false) };
    let ok = app.state::<Store>().get().slots_ok(c.id);
    let (approved, left) = consent(&c, &ok, buttons, &cur, how)?;
    if !approved.is_empty() {
        app.state::<Store>().update(|p| p.approve_slots(c.id, &approved));
    }
    send_macros(app, profile, buttons)?;
    Ok(left)
}

/// A button newly bound to a saved macro: put that macro in the mouse first (only written when the slot holds something
/// else). Not known is whether onboard profiles share the macro memory, so a slot is never trusted from memory.
fn send_macros(app: &AppHandle, profile: Option<u8>, buttons: &[Button; 8]) -> Result<(), String> {
    let dev = app.state::<Handle>().inner().clone();
    let st = dev.snapshot();
    let (Some(c), Some(cur)) = (st.caps.as_ref().filter(|c| c.macros && !c.onboard.macro_whole_pool), st.buttons) else { return Ok(()) };
    let p = app.state::<Store>().get();
    let slots = slots_to_send(p.macros_of(c.id), buttons, &cur);
    if slots.iter().any(|m| m.is_some()) {
        // a slot an unchanged button plays too is only replaced by saving the macros
        let keep = buttons.iter().zip(&cur).filter(|(n, c)| n == c && n[0] == 0x70).map(|(n, _)| n[1]).collect();
        dev.call_on(profile, MACRO_TIMEOUT, move |r| Cmd::UploadMacro(slots, keep, r))?;
    }
    Ok(())
}

/// The saved macros that `new` plays on a button where `cur` does not.
fn slots_to_send(saved: &[Option<prefs::Macro>], new: &[Button; 8], cur: &[Button; 8]) -> Vec<Option<prefs::Macro>> {
    let used = |s: usize| new.iter().zip(cur).any(|(n, c)| n != c && n[0] == 0x70 && n[1] as usize == s);
    saved.iter().enumerate().map(|(s, m)| m.clone().filter(|_| used(s))).collect()
}

/// unbind_empty against the macros saved now, for button tables stored earlier (history, presets,
/// per-app restore) that may point at a slot emptied since. Not for a mouse that keeps a slot until it is written
/// again: there the saved macros it plays are sent first, and the driver refuses a slot without a macro.
/// True = see `ready_macros`.
pub fn unbind_unsaved(app: &AppHandle, profile: Option<u8>, buttons: &mut [Button; 8]) -> Result<bool, String> {
    let st = app.state::<Handle>().snapshot();
    let left = ready_macros(app, profile, buttons, Consent::Auto)?;
    if let Some(c) = st.caps.as_ref().filter(|c| c.onboard.macro_whole_pool) {
        let p = app.state::<Store>().get();
        unbind_empty(buttons, &st.remappable(), |s| pool_has(c, p.macros_of(c.id), p.onboard.is_some(), s));
    }
    Ok(left)
}

/// Slot `s` holds a macro this app put there (slot 10 also the onboard autoclicker, on a mouse that has one).
fn pool_has(c: &driver::Caps, saved: &[Option<prefs::Macro>], autoclicker: bool, s: u8) -> bool {
    s == ONBOARD_SLOT && c.onboard_autoclick && autoclicker || saved.get(s as usize).is_some_and(|m| m.is_some())
}

/// The saved macros fit the mouse (slots, events, delays).
fn check_macros(c: &driver::Onboard, macros: &[Option<prefs::Macro>]) -> Result<(), String> {
    if macros.iter().skip(c.macro_slots as usize).any(|m| m.is_some()) {
        return Err(format!("maksimal {} macro", c.macro_slots));
    }
    for m in macros.iter().flatten() {
        if !(c.macro_min_events as usize..=c.macro_max_events as usize).contains(&m.events.len()) {
            return Err(format!("macro \"{}\" harus berisi {}–{} event", m.name, c.macro_min_events, c.macro_max_events));
        }
        if c.macro_keys_only && m.events.iter().any(|e| e.kind != protocol::MacroKind::Key) {
            return Err(format!("macro \"{}\": mouse ini hanya bisa memutar tombol keyboard", m.name));
        }
        if !m.events.iter().all(protocol::macro_event_ok) {
            return Err(format!("macro \"{}\" berisi tombol yang tidak dikenal", m.name));
        }
        if m.events.iter().any(|e| e.delay > c.macro_max_delay) {
            return Err(format!("jeda di macro \"{}\" maksimal {} ms", m.name, c.macro_max_delay));
        }
    }
    Ok(())
}

/// Slots saving `macros` writes: the filled ones, or any (so all) where the whole memory is replaced.
fn saved_slots(c: &driver::Caps, macros: &[Option<prefs::Macro>]) -> Vec<u8> {
    (0..c.onboard.macro_slots).filter(|&s| c.onboard.macro_whole_pool || macros.get(s as usize).is_some_and(|m| m.is_some())).collect()
}

/// Saves the user macro slots to the mouse. `confirmed`: the user agreed to lose the old macros of a mouse that cannot
/// show them. Buttons bound to a slot that was emptied get their default back.
#[tauri::command]
pub async fn save_macros(app: AppHandle, macros: Vec<Option<prefs::Macro>>, confirmed: Option<bool>) -> Result<device::State, String> {
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        need(&dev, |c| c.macros)?;
        let st = dev.snapshot();
        let profile = st.profile;
        let (Some(mut buttons), Some(c)) = (st.buttons, st.caps) else {
            return Err("Belum ada data tombol dari mouse.".into());
        };
        check_macros(&c.onboard, &macros)?;
        let old = app.state::<Store>().get();
        let onboard = old.onboard.clone().filter(|_| c.onboard_autoclick);
        let missing = unapproved(&c, &old.slots_ok(c.id), &saved_slots(&c, &macros));
        if !missing.is_empty() {
            if confirmed != Some(true) {
                return Err(overwrite_msg(&missing));
            }
            app.state::<Store>().update(|p| p.approve_slots(c.id, &missing));
        }
        upload_pool(&dev, &c, profile, &macros, onboard.as_ref())?;
        app.state::<Store>().update(|p| p.set_macros(c.id, macros.clone()));
        let has = |v: &[Option<prefs::Macro>], s: u8| v.get(s as usize).is_some_and(|m| m.is_some());
        // a slot this app never saved may hold a macro of the official app: its button stays, unless the pool was replaced
        let filled = |s: u8| {
            pool_has(&c, &macros, onboard.is_some(), s) || (!c.onboard.macro_whole_pool && !has(old.macros_of(c.id), s))
        };
        // buttons stored in the mouse's profile only change with the permanent save
        if !c.onboard.buttons_on_save && unbind_empty(&mut buttons, c.onboard.remappable, filled) {
            return dev.call_on(profile, device::CALL, move |r| Cmd::ApplyButtons(buttons, None, r));
        }
        Ok(dev.snapshot())
    })
    .await
}

/// Binds saved macro `slot` to `button`: mode 0 = play `count` times, 2 = repeat while held, 3 = until pressed again,
/// 4 = until any button (`Onboard::macro_modes`).
#[tauri::command]
pub async fn bind_macro(app: AppHandle, button: usize, slot: u8, mode: u8, count: u8, confirmed: Option<bool>) -> Result<device::State, String> {
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        need(&dev, |c| c.macros)?;
        let st = dev.snapshot();
        let profile = st.profile;
        let slots = st.remappable();
        let Some(c) = st.caps else { return Err("Mouse tidak terhubung.".into()) };
        let saved = app.state::<Store>().get().macros_of(c.id).get(slot as usize).is_some_and(|m| m.is_some());
        if !saved || slot >= c.onboard.macro_slots {
            return Err("Simpan macro ke mouse dulu sebelum dipasang.".into());
        }
        let action = protocol::macro_binding(slot, mode, count);
        if !slots.contains(&button) || !c.onboard.macro_modes.contains(&mode) || action[2] > c.onboard.macro_max_count {
            return Err("pengaturan tombol macro tidak valid".into());
        }
        let Some(mut buttons) = st.buttons else { return Err("Belum ada data tombol dari mouse.".into()) };
        buttons[button] = action;
        ready_macros(&app, profile, &mut buttons, Consent::asked(confirmed))?;
        dev.call_on(profile, device::CALL, move |r| Cmd::ApplyButtons(buttons, None, r))
    })
    .await
}

/// The macros this PC plays itself (pcmacro.rs), all at once. At work right away; the mouse is not involved.
#[tauri::command]
pub fn set_pc_macros(app: AppHandle, cfg: pcmacro::Config) -> Result<PrefsView, String> {
    cfg.validate()?;
    cfg.clash(&app.state::<Store>().get().autoclick)?;
    pcmacro::configure(cfg.clone());
    app.state::<Store>().update(|p| p.pc_macros = cfg);
    Ok(prefs_view(&app))
}

#[cfg(test)]
mod macro_tests {
    use super::super::mouse::profile_switch_ok;
    use super::*;
    use driver::{Caps, Onboard};

    const PLAY: fn(u8) -> Button = |slot| [0x70, slot, 1, 0];

    fn caps(readable: bool, whole: bool) -> Caps {
        let o = driver::spirit::CAPS.onboard.clone();
        Caps { id: "x", onboard_autoclick: false, onboard: Onboard { macro_slots: 10, macro_readable: readable, macro_whole_pool: whole, ..o }, ..driver::spirit::CAPS.clone() }
    }
    fn mac(name: &str) -> Option<prefs::Macro> {
        Some(prefs::Macro { name: name.into(), events: protocol::autoclick_macro(1, 20) })
    }
    fn with(slots: &[(usize, u8)]) -> [Button; 8] {
        let mut b = DEFAULT_ACTIONS;
        for &(i, s) in slots {
            b[i] = PLAY(s);
        }
        b
    }

    /// The tenth macro goes to a mouse without the onboard autoclicker; the Spirit keeps slot 10 for it.
    #[test]
    fn tenth_slot() {
        let macros: Vec<_> = (0..10).map(|i| mac(&i.to_string())).collect();
        let ac = prefs::Onboard { button: 3, click: 1, period_ms: 50, hold: true };
        let other = caps(false, true);
        let names = |v: Vec<Option<prefs::Macro>>| v.into_iter().map(|m| m.map(|m| m.name)).collect::<Vec<_>>();
        let all: Vec<_> = (0..10).map(|i| Some(i.to_string())).collect();
        assert_eq!(names(pool_slots(&other, &macros, Some(&ac))), all);
        let spirit = &driver::spirit::CAPS;
        let mut want = all.clone();
        want[9] = Some("Autoclicker".into());
        assert_eq!(names(pool_slots(spirit, &macros, Some(&ac))), want);
        assert_eq!(pool_slots(spirit, &macros, None).len(), 9);
        // a saved Spirit autoclicker does not fill slot 10 of another mouse
        assert!(pool_has(spirit, &[], true, 9) && !pool_has(&other, &[], true, 9) && pool_has(&other, &macros, false, 9));
    }

    /// Saving: asks for the filled slots, or for all where the whole memory is replaced.
    #[test]
    fn consent_when_saving() {
        let macros = vec![None, mac("a"), None, mac("b")];
        let one = caps(false, false);
        assert_eq!(unapproved(&one, &[], &saved_slots(&one, &macros)), [1, 3]);
        assert_eq!(unapproved(&one, &[1], &saved_slots(&one, &macros)), [3]);
        assert!(unapproved(&one, &[1, 3], &saved_slots(&one, &macros)).is_empty());
        let whole = caps(false, true);
        assert_eq!(unapproved(&whole, &[], &saved_slots(&whole, &[])).len(), 10);
        let readable = caps(true, false);
        assert!(unapproved(&readable, &[], &saved_slots(&readable, &macros)).is_empty());
        assert_eq!(overwrite_msg(&[1, 3]), "Macro lama di slot 2, 4 tidak bisa dibaca atau dikembalikan. Setujui dulu untuk menimpanya.");
    }

    /// Binding from the window: refused until the user agreed; then those slots are remembered.
    #[test]
    fn consent_when_binding() {
        let c = caps(false, false);
        let cur = with(&[(2, 5)]);
        let mut new = with(&[(2, 5), (3, 1)]);
        let want = new;
        assert!(consent(&c, &[], &mut new, &cur, Consent::Ask).unwrap_err().contains("slot 2 "));
        assert_eq!(consent(&c, &[], &mut new, &cur, Consent::Given), Ok((vec![1], false)));
        assert_eq!(consent(&c, &[1], &mut new, &cur, Consent::Ask), Ok((vec![], false)));
        assert_eq!(new, want);
        let mut p = prefs::Prefs::default();
        p.approve_slots("x", &[1]);
        p.approve_slots("x", &[0, 1]);
        assert_eq!((p.slots_ok("x"), p.slots_ok("y")), (vec![0, 1], vec![]));
        assert_eq!(p.slots_ok("spirit").len(), 10, "the Spirit never asked");
    }

    /// Preset, history, app rule: nobody to ask, so that button stays and the rest goes through.
    #[test]
    fn consent_on_its_own() {
        let c = caps(false, false);
        let cur = DEFAULT_ACTIONS;
        let mut new = with(&[(3, 1), (4, 2)]);
        new[1] = [0x30, 0xE9, 0, 0];
        assert_eq!(consent(&c, &[2], &mut new, &cur, Consent::Auto), Ok((vec![], true)));
        assert_eq!(new, { let mut b = with(&[(4, 2)]); b[1] = [0x30, 0xE9, 0, 0]; b });
        // a mouse whose macros can be read: unchanged
        let mut new = with(&[(3, 1)]);
        assert_eq!(consent(&caps(true, false), &[], &mut new, &cur, Consent::Auto), Ok((vec![], false)));
        assert_eq!(new, with(&[(3, 1)]));
    }

    #[test]
    fn risky_profile_switch_needs_a_yes() {
        let mut c = caps(true, false);
        assert!(profile_switch_ok(Some(&c), Some(1), 2, false));
        c.onboard.profile_may_overwrite = true;
        assert!(!profile_switch_ok(Some(&c), Some(1), 2, false));
        assert!(profile_switch_ok(Some(&c), Some(1), 2, true) && profile_switch_ok(Some(&c), Some(2), 2, false));
    }
}
