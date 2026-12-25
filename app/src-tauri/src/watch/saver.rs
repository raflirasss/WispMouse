//! Battery saver: a low polling rate while the battery is nearly empty.

use super::*;

pub(super) const SAVER_AT: u8 = 20;

/// Battery saver decision. `restore` = the saver is active (the 1000 Hz index it lowered; that list may have changed
/// since, so 1000 Hz is looked up again).
/// Returns the polling index to write, if any.
pub fn saver_step(st: &State, enabled: bool, rule_active: bool, restore: &mut Option<u8>) -> Option<u8> {
    let (Some(b), Some(s)) = (&st.battery, &st.settings) else { return None };
    let charging = st.charging();
    // on the cable some mice report a fixed 1000 Hz: leave the saver's state alone until back on the dongle
    if !(st.connected && st.responding && !st.official_app) || st.mode.as_deref() == Some("Kabel USB") {
        return None;
    }
    // drops 1000 Hz to 500 Hz; a mouse without both rates, or a connection that does not take both now
    // (`limits`), is left alone, its restore kept for later (indices come from its rate list)
    if !(st.rate_live() && st.rate_ok(1000) && st.rate_ok(500)) {
        return None;
    }
    let (Some(rate_1000), Some(rate_500)) = (st.rate_idx_of(1000), st.rate_idx_of(500)) else { return None };
    match *restore {
        // charging, switched off, or charged meanwhile (e.g. on the cable)
        Some(_) if charging || !enabled || b.percent.is_some_and(|p| p > SAVER_AT + 5) => {
            *restore = None;
            // only put it back if nobody changed the polling since
            (s.rate_idx == rate_500).then_some(rate_1000)
        }
        None if enabled && !charging && !rule_active && s.rate_idx == rate_1000 && b.percent.is_some_and(|p| p <= SAVER_AT) => {
            *restore = Some(rate_1000);
            Some(rate_500)
        }
        _ => None,
    }
}

/// Where this mouse's restore is kept: under its name, or without one when it had not told it yet.
pub(super) fn saver_key(kept: &std::collections::BTreeMap<String, u8>, st: &State) -> String {
    let nameless = format!("{}/{}", driver_id(st), st.caps.as_ref().map_or("", |c| c.name));
    let key = mouse_key(st);
    if !kept.contains_key(&key) && kept.contains_key(&nameless) { nameless } else { key }
}

/// Runs the battery saver on each state change. Sends without waiting (called from the HID thread).
pub fn saver(app: &AppHandle, st: &State) {
    let store = app.state::<Store>();
    let p = store.get();
    let key = saver_key(&p.saver_restores, st);
    let before = p.saver_restores.get(&key).copied().or(p.saver_restore);
    let mut restore = before;
    let write = saver_step(st, p.saver, RULE_ACTIVE.load(Ordering::Relaxed), &mut restore);
    if restore != before {
        store.update(|p| {
            p.saver_restore = None;
            match restore {
                Some(idx) => p.saver_restores.insert(key, idx),
                None => p.saver_restores.remove(&key),
            };
        });
    }
    let Some(idx) = write else { return };
    if let Some(dev) = app.try_state::<Handle>() {
        // the popup comes from the Observer when the new polling shows up, labelled "Hemat baterai"
        SAVER_CHANGED.store(true, Ordering::Relaxed);
        // called on the HID thread: wait for the result elsewhere. A write that fails shows no new polling, so the
        // label must not stick to the next polling change the user makes.
        let dev = dev.inner().clone();
        std::thread::spawn(move || {
            if dev.call(move |r| Cmd::SetRate(idx, Some(r))).is_err() {
                SAVER_CHANGED.store(false, Ordering::Relaxed);
            }
        });
    }
}

pub(super) static SAVER_CHANGED: AtomicBool = AtomicBool::new(false);
