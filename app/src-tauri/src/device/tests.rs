use super::*;

#[test]
fn stage_edit_is_not_merged_onto_another_profile() {
    let mut from = crate::protocol::DEFAULT_SETTINGS;
    (from.dpi_count, from.active_stage) = (3, 2);
    from.extras.extend([("default_stage".to_string(), 2), ("shift_stage".to_string(), 1)]);
    let mut new = from.clone();
    new.dpi[0] += 50;
    // what is not part of the stage list may have moved: it is kept, the edit goes on top
    let mut now = from.clone();
    now.active_stage = 3;
    now.scroll_reversed = !from.scroll_reversed;
    let got = stage_edit(&new, Some(&from), Some(&now)).unwrap();
    assert_eq!((got.dpi[0], got.active_stage, got.scroll_reversed), (new.dpi[0], 3, now.scroll_reversed));

    let changes: [fn(&mut Settings); 4] = [
        |s| s.dpi_count = 2,
        |s| s.dpi[1] += 100,
        |s| {
            s.extras.insert("default_stage".into(), 3);
        },
        |s| {
            s.extras.insert("shift_stage".into(), 3);
        },
    ];
    for change in changes {
        let mut now = from.clone();
        change(&mut now);
        assert!(stage_edit(&new, Some(&from), Some(&now)).unwrap_err().contains("sudah berubah"));
    }
    assert!(stage_edit(&new, None, Some(&from)).is_err());
    assert!(stage_edit(&new, Some(&from), None).is_err());
}

/// A mouse that does not report its DPI button: fresh_settings gives what it has now (or fails).
struct Fake {
    fresh: Result<Option<Settings>, String>,
    applied: std::sync::Arc<Mutex<Vec<Settings>>>,
}

impl Driver for Fake {
    fn caps(&self) -> &'static Caps {
        &driver::spirit::CAPS
    }
    fn connect(&mut self, _cx: &Ctx) -> driver::Connect {
        unreachable!()
    }
    fn is_open(&self) -> bool {
        true
    }
    fn release(&mut self) {}
    fn plug_changed(&mut self) -> bool {
        false
    }
    fn read_all(&mut self, _cx: &Ctx) {}
    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        None
    }
    fn pump(&mut self, _cx: &Ctx) {}
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if let Ok(Some(s)) = &self.fresh {
            let s = s.clone();
            cx.update(|st| st.settings = Some(s));
        }
        self.fresh.clone()
    }
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        self.applied.lock().unwrap().push(new.clone());
        cx.update(|st| st.settings = Some(new));
        Ok(())
    }
}

fn worker(fresh: Result<Option<Settings>, String>) -> (Worker, std::sync::Arc<Mutex<Vec<Settings>>>, std::sync::Arc<Mutex<Vec<Event>>>) {
    let applied = std::sync::Arc::new(Mutex::new(Vec::new()));
    let events = std::sync::Arc::new(Mutex::new(Vec::new()));
    let ev = events.clone();
    let st = State {
        connected: true,
        responding: true,
        settings: Some(crate::protocol::DEFAULT_SETTINGS),
        buttons: Some(crate::protocol::DEFAULT_BUTTONS),
        ..Default::default()
    };
    let cx = Ctx { shared: std::sync::Arc::new(Mutex::new(st)), on_event: Box::new(move |_, e| ev.lock().unwrap().push(e)) };
    let drivers: Vec<Box<dyn Driver>> = vec![Box::new(Fake { fresh, applied: applied.clone() })];
    let w = Worker { active: Some(0), ..Worker::new(mpsc::channel().1, cx, drivers, Default::default()) };
    (w, applied, events)
}

/// A mouse that shows `now` when it is read again, and a variant of its driver known only once it is open.
struct Held {
    now: State,
    wrote: std::sync::Arc<Mutex<(Vec<[Button; 8]>, Vec<Light>)>>,
    open: bool,
    variants: [&'static Caps; 2],
}

impl Driver for Held {
    fn caps(&self) -> &'static Caps {
        self.variants[self.open as usize]
    }
    fn connect(&mut self, _cx: &Ctx) -> driver::Connect {
        self.open = true;
        driver::Connect::Ok
    }
    fn is_open(&self) -> bool {
        self.open
    }
    fn release(&mut self) {}
    fn plug_changed(&mut self) -> bool {
        false
    }
    fn read_all(&mut self, cx: &Ctx) {
        let n = self.now.clone();
        cx.update(|s| (s.buttons, s.light, s.profile) = (n.buttons, n.light, n.profile));
    }
    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        None
    }
    fn pump(&mut self, _cx: &Ctx) {}
    fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
        unreachable!()
    }
    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        self.wrote.lock().unwrap().0.push(new);
        cx.update(|s| s.buttons = Some(new));
        Ok(())
    }
    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        self.wrote.lock().unwrap().1.push(new.clone());
        cx.update(|s| s.light = Some(new.clone()));
        Ok(())
    }
}

/// Buttons and light as settings: only what the user changed, the rest as the mouse has it now.
#[test]
fn window_edit_keeps_other_buttons_and_light() {
    let light = |c: [&str; 2], effect, brightness| Light { colors: c.iter().map(|c| Some(c.to_string())).collect(), effect: Some(effect), brightness: Some(brightness), speed: Some(1) };
    let shown = crate::protocol::DEFAULT_BUTTONS;
    let mut held = shown;
    held[2] = [0x30, 0xE9, 0, 0]; // other software
    let (l_shown, l_held) = (light(["#000001", "#000002"], 1, 2), light(["#000001", "#0000ff"], 1, 3));
    let make = |now_profile| {
        let wrote = std::sync::Arc::new(Mutex::new((vec![], vec![])));
        let (mut w, _, events) = worker(Ok(None));
        w.cx.update(|s| (s.light, s.profile) = (Some(l_shown.clone()), Some(1)));
        let now = State { buttons: Some(held), light: Some(l_held.clone()), profile: Some(now_profile), ..Default::default() };
        w.drivers = vec![Box::new(Held { now, wrote: wrote.clone(), open: true, variants: [&driver::spirit::CAPS; 2] })];
        (w, wrote, events)
    };
    let (tx, rx) = mpsc::channel();
    let mut new = shown;
    new[4] = [0x21, 0x55, 0, 0];
    let want = std::array::from_fn(|i| if i == 4 { new[4] } else { held[i] });

    let (mut w, wrote, events) = make(1);
    w.handle(Cmd::ApplyButtons(new, None, tx.clone()));
    assert!(rx.recv().unwrap().is_ok());
    assert_eq!(wrote.lock().unwrap().0, [want]);
    w.handle(Cmd::ApplyLight(light(["#000001", "#000002"], 2, 2), Some(l_shown.clone()), tx.clone()));
    assert!(rx.recv().unwrap().is_ok());
    assert_eq!(wrote.lock().unwrap().1, [light(["#000001", "#0000ff"], 2, 3)]);
    // history holds what the mouse really had, one entry per change
    let had: Vec<_> = events.lock().unwrap().iter().filter_map(|e| if let Event::Wrote(_, b, l, _) = e { Some((*b, l.clone().unwrap())) } else { None }).collect();
    assert_eq!(had, [(held, l_held.clone()), (held, l_held.clone())]);

    // moved to another onboard profile meanwhile: nothing is written
    let (mut w, wrote, _) = make(2);
    w.handle(Cmd::ApplyButtons(new, None, tx));
    assert_eq!(rx.recv().unwrap().unwrap_err(), driver::OTHER_PROFILE);
    assert!(wrote.lock().unwrap().0.is_empty());
}

/// ATK mice without a light or a bottom button are told apart only once open: their caps count, not the family's.
#[test]
fn caps_come_from_the_opened_variant() {
    let full = driver::caps_of("atk-3395").unwrap();
    let less: &'static Caps = Box::leak(Box::new(Caps { onboard: driver::Onboard { lighting: None, remappable: &[1, 2, 3, 4], ..full.onboard.clone() }, ..full.clone() }));
    let (mut w, ..) = worker(Ok(None));
    w.active = None;
    w.drivers = vec![Box::new(Held { now: State::default(), wrote: Default::default(), open: false, variants: [full, less] })];
    assert!(w.connect_round(&[full.usb_ids[0]]).0);
    let c = w.state().caps.unwrap();
    assert!(full.onboard.lighting.is_some() && c.onboard.lighting.is_none());
    assert_eq!(c.onboard.remappable, [1, 2, 3, 4]);
}

/// The window changes one field; what other software changed on the mouse meanwhile is not written back.
#[test]
fn window_edit_keeps_what_changed_on_the_mouse() {
    let shown = Settings { extras: [("lod".to_string(), 1), ("sleep".to_string(), 5)].into(), ..crate::protocol::DEFAULT_SETTINGS };
    let mut now = shown.clone();
    now.scroll_reversed = !shown.scroll_reversed;
    (now.rate_idx, now.dpi[1], now.debounce_ms) = (2, 1000, 4);
    now.extras.insert("lod".into(), 2);
    let mut new = shown.clone();
    new.dpi[0] = 600;
    new.extras.insert("sleep".into(), 9);
    let mut want = now.clone();
    want.dpi[0] = 600;
    want.extras.insert("sleep".into(), 9);

    let (mut w, applied, events) = worker(Ok(Some(now.clone())));
    w.cx.update(|s| s.settings = Some(shown.clone()));
    let (tx, rx) = mpsc::channel();
    w.handle(Cmd::ApplySettings(new.clone(), None, tx.clone()));
    assert!(rx.recv().unwrap().is_ok());
    assert_eq!(*applied.lock().unwrap(), [want.clone()]);
    // one history entry, and it holds what the mouse really had
    let wrote = |ev: &Mutex<Vec<Event>>| ev.lock().unwrap().iter().filter_map(|e| if let Event::Wrote(s, ..) = e { Some(s.clone()) } else { None }).collect::<Vec<_>>();
    assert_eq!(wrote(&events), [now.clone()]);

    // State already shows the mouse's new values, the window's edit began before: its own base counts
    let (mut w, applied, _) = worker(Ok(None));
    w.cx.update(|s| s.settings = Some(now.clone()));
    w.handle(Cmd::ApplySettings(new.clone(), Some(shown.clone()), tx.clone()));
    assert_eq!(*applied.lock().unwrap(), [want]);

    // a preset is the whole setup: every value of it is written
    let (mut w, applied, _) = worker(Ok(Some(now.clone())));
    w.cx.update(|s| s.settings = Some(shown.clone()));
    w.handle(Cmd::ApplyAll(new.clone(), crate::protocol::DEFAULT_BUTTONS, None, None));
    assert_eq!(*applied.lock().unwrap(), [new]);

    // fewer stages while the mouse moved to a higher one
    let fewer = Settings { dpi_count: 2, active_stage: 1, ..shown.clone() };
    let from = Settings { active_stage: 1, ..shown.clone() };
    assert_eq!(rebase(&fewer, &from, &Settings { active_stage: 5, ..shown }).active_stage, 2);
}

/// Buttons stored in the profile: a preset still applies its settings and leaves them alone.
#[test]
fn a_preset_never_changes_stored_buttons() {
    let base = &driver::spirit::CAPS;
    let caps = Caps { buttons: true, onboard: driver::Onboard { buttons_on_save: true, save_permanent: true, ..base.onboard.clone() }, ..(*base).clone() };
    let (mut w, applied, _) = worker(Ok(Some(crate::protocol::DEFAULT_SETTINGS)));
    w.cx.update(|s| s.caps = Some(caps));
    let mut new = crate::protocol::DEFAULT_SETTINGS;
    new.scroll_reversed = !new.scroll_reversed;
    let mut b = crate::protocol::DEFAULT_BUTTONS;
    b[3] = [0; 4];
    let (tx, rx) = mpsc::channel();
    // the Fake driver has no apply_buttons of its own: a call would fail the command
    w.handle(Cmd::ApplyAll(new.clone(), b, None, Some(tx)));
    assert!(rx.recv().unwrap().is_ok());
    assert_eq!(*applied.lock().unwrap(), [new]);
}

/// Lights stored in the profile: a preset leaves them alone too, whatever it holds.
#[test]
fn a_preset_never_changes_stored_lights() {
    for on_save in [true, false] {
        let base = &driver::spirit::CAPS;
        let caps = Caps { onboard: driver::Onboard { light_on_save: on_save, save_permanent: true, ..base.onboard.clone() }, ..(*base).clone() };
        let (mut w, _, _) = worker(Ok(Some(crate::protocol::DEFAULT_SETTINGS)));
        w.cx.update(|s| (s.caps, s.light) = (Some(caps), Some(Light::default())));
        let (tx, rx) = mpsc::channel();
        let light = Light { effect: Some(1), ..Default::default() };
        w.handle(Cmd::ApplyAll(crate::protocol::DEFAULT_SETTINGS, crate::protocol::DEFAULT_BUTTONS, Some(light), Some(tx)));
        // the Fake driver has no lights: asked for them it refuses
        assert_eq!(rx.recv().unwrap().is_ok(), on_save);
    }
}

#[test]
fn one_field_change_starts_from_the_mouse() {
    let stale = crate::protocol::DEFAULT_SETTINGS;
    let mut now = stale.clone();
    now.active_stage = if stale.active_stage == 1 { 2 } else { 1 };
    // the mouse is on another stage (DPI button): a rate change keeps it and the undo entry is the fresh base
    let (mut w, applied, events) = worker(Ok(Some(now.clone())));
    let rate = if stale.rate_idx == 1 { 2 } else { 1 };
    w.handle(Cmd::SetRate(rate, None));
    let got = applied.lock().unwrap().clone();
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].active_stage, now.active_stage);
    assert_eq!(got[0].rate_idx, rate);
    let wrote: Vec<_> = events.lock().unwrap().iter().filter_map(|e| if let Event::Wrote(s, ..) = e { Some(s.clone()) } else { None }).collect();
    assert_eq!(wrote, vec![now.clone()]);
    // picking the stage the mouse is already on writes nothing worth an undo entry
    let (mut w, _, events) = worker(Ok(Some(now.clone())));
    w.handle(Cmd::SetStage(now.active_stage));
    assert!(!events.lock().unwrap().iter().any(|e| matches!(e, Event::Wrote(..))));
    // re-read not answered: nothing is written, the error is shown
    let (mut w, applied, events) = worker(Err("Mouse tidak menjawab".into()));
    w.handle(Cmd::SetRate(rate, None));
    assert!(applied.lock().unwrap().is_empty());
    assert!(!events.lock().unwrap().iter().any(|e| matches!(e, Event::Wrote(..))));
    assert!(w.state().error.is_some());
    // drivers that hear their DPI button keep using State
    let (mut w, applied, _) = worker(Ok(None));
    w.handle(Cmd::SetRate(rate, None));
    assert_eq!(applied.lock().unwrap()[0].active_stage, stale.active_stage);
}

#[test]
fn official_exe_name() {
    let c = &driver::spirit::CAPS;
    assert!(is_official_exe(c, "press play spirit gaming mouse.EXE"));
    assert!(!is_official_exe(c, "Press Play SPIRIT Gaming Mouse"));
}

#[test]
fn rates_come_from_caps() {
    let mut st = State { caps: Some(driver::spirit::CAPS.clone()), ..Default::default() };
    assert_eq!(st.rate_idx_of(1000), Some(4));
    assert_eq!(st.rate_idx_of(8000), None);
    st.settings = Some(crate::protocol::DEFAULT_SETTINGS);
    assert_eq!(st.rate_hz(), Some(1000));
    st.caps = None;
    assert_eq!(st.rate_hz(), None);
}

#[test]
fn official_app_blocks_only_mice_with_its_usb_ids() {
    use driver::{compx, logitech, spirit, yjx};
    let spirit_app: &[&Caps] = &[&spirit::CAPS];
    // Spirit, NOVA Ergo v2 and ATLAS Lite share A8A4/A8A5:2255
    assert!(blocked(spirit_app, &spirit::CAPS));
    assert!(blocked(spirit_app, &yjx::CAPS_NOVA));
    assert!(blocked(spirit_app, &yjx::CAPS_ATLAS));
    assert!(!blocked(spirit_app, &logitech::CAPS));
    assert!(!blocked(spirit_app, &compx::CAPS_AERO));
    // SPIRITProDSed.exe holds the Spirit Pro only
    let pro_app: &[&Caps] = &[&compx::CAPS_SPIRIT_PRO];
    assert!(blocked(pro_app, &compx::CAPS_SPIRIT_PRO));
    assert!(!blocked(pro_app, &compx::CAPS_AERO));
    assert!(!blocked(pro_app, &compx::CAPS_IRIS));
    assert!(!blocked(pro_app, &logitech::CAPS));
    assert!(!blocked(pro_app, &spirit::CAPS));
    assert!(!blocked(&[], &spirit::CAPS));
}

#[test]
fn official_app_shown_only_when_its_mouse_is_plugged() {
    use driver::{compx, spirit};
    let all = driver::caps_all();
    let apps: &[&'static Caps] = &[&compx::CAPS_SPIRIT_PRO, &spirit::CAPS];
    // nothing of theirs plugged in (only a Logitech receiver)
    assert_eq!(plugged_app(apps, &all, &[(0x046D, 0xC52B)]), None);
    assert_eq!(plugged_app(apps, &all, &[]), None);
    // Spirit Pro dongle
    assert_eq!(plugged_app(apps, &all, &[(0x046D, 0xC52B), (0x3554, 0xF5D5)]).map(|c| c.id), Some("spirit-pro"));
    // a NOVA / ATLAS Lite dongle counts for the SPIRIT app (same ids)
    assert_eq!(plugged_app(apps, &all, &[(0xA8A5, 0x2255)]).map(|c| c.id), Some("spirit"));
    // an AERO is not held by SPIRITProDSed.exe
    assert_eq!(plugged_app(&[&compx::CAPS_SPIRIT_PRO], &all, &[(0x3554, 0xFB35)]), None);
}

/// AERO and Ignix Xtreme share 3554:FB35/FB36: no driver opens them, and the mouse is not shown as AERO (held by
/// an official app) either. The Ignix Xtreme ids of its own belong to its driver alone.
#[test]
fn family_takes_only_unlisted_ids_of_its_vendors() {
    let listed = *driver::listed_ids().iter().next().unwrap();
    let fam = [(listed.0, 0xFF00)];
    assert!(!family_present(&[], &[(listed.0, 0xFFFE)])); // no family: own ids only
    assert!(!family_present(&fam, &[listed])); // a listed id stays with its own driver
    assert!(family_present(&fam, &[(listed.0, 0xFFFE)])); // a new id of the vendor is offered
    assert!(!family_present(&fam, &[(listed.0 ^ 0x0101, 0xFFFE)])); // another vendor is not
    for id in NEVER_OPENED {
        assert!(!driver::is_unlisted(*id) && !family_present(&[(id.0, 0xFF00)], &[*id]));
    }
}

#[test]
fn shared_aero_ids_open_nothing() {
    use driver::{compx, vortex_xtreme};
    let all = driver::caps_all();
    for id in NEVER_OPENED {
        let claim: Vec<_> = all.iter().filter(|c| c.usb_ids.contains(id)).map(|c| c.id).collect();
        let want: &[&str] = if id.1 == 0xFB35 { &["aero", "redragon-m933"] } else { &["aero"] };
        assert_eq!(claim, want, "{id:04X?}");
        let apps: Vec<&'static Caps> = all.iter().copied().filter(|c| c.official_app.is_some()).collect();
        assert_eq!(plugged_app(&apps, &all, &[*id]), None);
    }
    let mut aero = compx::Compx::new(&compx::AERO);
    let (w, ..) = worker(Ok(None));
    assert!(matches!(aero.connect(&w.cx), driver::Connect::Absent));
    for g in [&vortex_xtreme::P3950, &vortex_xtreme::P3341] {
        let x = vortex_xtreme::Xtreme::new(g);
        let c = x.caps();
        assert!(!c.usb_ids.iter().any(|id| NEVER_OPENED.contains(id)));
        for id in c.usb_ids {
            let claim: Vec<_> = all.iter().filter(|o| o.usb_ids.contains(id)).map(|o| o.id).collect();
            assert!(claim.iter().all(|i| i.starts_with("vortex-ignix-xtreme") || *i == "attackshark-v2air" || *i == "scyrox"), "{id:04X?} {claim:?}");
            assert!(maybe_present(c, &[*id]));
        }
    }
}

#[test]
fn plug_filter() {
    use driver::{compx, logitech, spirit};
    let present = [(0xA8A4, 0x2255)];
    assert!(maybe_present(&spirit::CAPS, &present));
    assert!(!maybe_present(&compx::CAPS_AERO, &present));
    assert!(!maybe_present(&compx::CAPS_AERO, &[]));
    // Logitech keeps its own PID tables: always asked
    assert!(maybe_present(&logitech::CAPS, &[]));
    // every unfiltered id is a real driver
    let all = driver::caps_all();
    assert!(UNFILTERED.iter().all(|u| all.iter().any(|c| c.id == *u)));
    assert!(BY_VID.iter().all(|(u, _)| all.iter().any(|c| c.id == *u)));
}

#[test]
fn caps_switch_clears_readings() {
    use driver::{compx, spirit};
    let mut st = State {
        caps: Some(spirit::CAPS.clone()),
        settings: Some(crate::protocol::DEFAULT_SETTINGS),
        buttons: Some(crate::protocol::DEFAULT_BUTTONS),
        stored: Some(Default::default()),
        ..Default::default()
    };
    st.set_caps(&spirit::CAPS, Default::default()); // same mouse: kept, but its settings are read anew
    assert!(st.settings.is_none() && st.buttons.is_some());
    st.set_caps(&compx::CAPS_SPIRIT_PRO, Default::default()); // official app of another mouse took over
    assert!(st.settings.is_none() && st.buttons.is_none() && st.stored.is_none() && st.battery.is_none() && st.firmware.is_none());
    assert_eq!(st.caps.as_ref().map(|c| c.id), Some("spirit-pro"));
}

#[test]
fn probe_until_answered_and_read() {
    let mut st = State { responding: false, ..Default::default() };
    assert!(needs_probe(&st));
    st.responding = true;
    assert!(needs_probe(&st)); // settings still missing
    st.settings = Some(crate::protocol::DEFAULT_SETTINGS);
    assert!(!needs_probe(&st));
    // an empty block taken for settings; one known value is enough
    let mut s = Settings { rate_idx: 0, dpi: [0; crate::protocol::STAGES], ..crate::protocol::DEFAULT_SETTINGS };
    st.settings = Some(s.clone());
    assert!(needs_probe(&st));
    s.dpi[1] = 800;
    st.settings = Some(s);
    assert!(!needs_probe(&st));
    st.responding = false; // asleep
    assert!(needs_probe(&st));
    // detected-only mouse: no settings to wait for
    let caps = Caps { settings: false, ..driver::spirit::CAPS.clone() };
    let st = State { responding: true, caps: Some(caps), ..Default::default() };
    assert!(!needs_probe(&st));
}

fn bat(percent: Option<u8>, charging: bool) -> Option<Battery> {
    Some(Battery { percent, charging, ..Battery::now() })
}

#[test]
fn charging_from_flag_or_cable() {
    let mut st = State { battery: bat(Some(50), false), ..Default::default() };
    assert!(!st.charging());
    st.battery = bat(Some(50), true); // the mouse's own flag (dock)
    assert!(st.charging());
    // cable in, driver left the flag false (dell, logitech, ...): charging
    st.battery = bat(Some(50), false);
    st.cable = true;
    assert!(st.charging());
    // no battery reading, or a wired-only mouse: not charging
    st.battery = None;
    assert!(!st.charging());
    st.battery = bat(None, false);
    st.battery_none = true;
    assert!(!st.charging());
}

#[test]
fn rate_ok_follows_limits() {
    let mut st = State { caps: Some(driver::spirit::CAPS.clone()), ..Default::default() };
    assert!(st.rate_ok(1000) && st.rate_ok(500));
    assert!(!st.rate_ok(8000)); // not one of its rates
    st.limits = Some(driver::Limits { rates_hz: Some(vec![1000]), ..Default::default() }); // cable: 1000 Hz only
    assert!(st.rate_ok(1000) && !st.rate_ok(500));
    st.limits = Some(driver::Limits { rates_hz: Some(vec![]), ..Default::default() });
    assert!(!st.rate_ok(1000));
    st.caps = None;
    st.limits = None;
    assert!(!st.rate_ok(1000));
}

#[test]
fn reading_without_level_keeps_the_last() {
    let prev = Battery { percent: Some(64), charging: false, ..Battery::now() };
    assert_eq!(Battery { percent: None, charging: true, ..Battery::now() }.keep(Some(&prev)), Battery { percent: Some(64), charging: true, ..Battery::now() }.old());
    assert_eq!(Battery { percent: Some(70), charging: true, ..Battery::now() }.keep(Some(&prev)).percent, Some(70));
    assert_eq!(Battery { percent: None, charging: true, ..Battery::now() }.keep(None).percent, None);
}

/// Whatever a driver puts in State: an answer without a level keeps the known one as stale, with its age; a real one
/// (even the same number) clears the mark; another mouse starts empty.
#[test]
fn stale_level_in_state() {
    let cx = Ctx { shared: Arc::new(Mutex::new(State { caps: Some(driver::spirit::CAPS.clone()), ..Default::default() })), on_event: Box::new(|_, _| {}) };
    let put = |percent| cx.update(|s| s.battery = Some(Battery { percent, ..Battery::now() }));
    let got = || cx.state().battery.map(|b| (b.percent, b.stale));
    put(None);
    assert_eq!(got(), Some((None, false)), "never known: nothing to be stale");
    cx.level_is_old();
    assert_eq!(got(), Some((None, false)));
    put(Some(80));
    let at = cx.state().battery.unwrap().at.0;
    put(None);
    put(None);
    assert_eq!(got(), Some((Some(80), true)));
    assert_eq!(cx.state().battery.unwrap().at.0, at);
    cx.update(|s| s.responding = true);
    assert_eq!(got(), Some((Some(80), true)), "an unrelated change");
    put(Some(80));
    assert_eq!(got(), Some((Some(80), false)));
    cx.level_is_old();
    assert_eq!(got(), Some((Some(80), true)));
    put(Some(20));
    assert_eq!(got(), Some((Some(20), false)), "a drop is shown at once");
    cx.update(|s| {
        s.caps = Some(driver::logitech::superlight_caps().clone());
        s.battery = Some(Battery::now());
    });
    assert_eq!(got(), Some((None, false)));
}

#[test]
fn silent_battery_tick_means_asleep() {
    let st = State { responding: true, caps: Some(driver::spirit::CAPS.clone()), ..Default::default() };
    assert!(silent_means_asleep(&st));
    assert!(!silent_means_asleep(&State { battery_none: true, ..st.clone() })); // wired-only model
    assert!(!silent_means_asleep(&State { responding: false, ..st.clone() })); // already marked
    let detected = Caps { settings: false, ..driver::spirit::CAPS.clone() };
    assert!(!silent_means_asleep(&State { caps: Some(detected), ..st.clone() }));
    let no_battery = Caps { battery: false, ..driver::spirit::CAPS.clone() };
    assert!(!silent_means_asleep(&State { caps: Some(no_battery), ..st.clone() }));
}

/// A driver whose connect() follows a script: (error it puts in State or None, 0 = Absent / 1 = Ok / 2 = Failed).
struct Scripted {
    script: std::collections::VecDeque<(Option<&'static str>, u8)>,
    open: bool,
}

impl Driver for Scripted {
    fn caps(&self) -> &'static Caps {
        &driver::spirit::CAPS
    }
    fn connect(&mut self, cx: &Ctx) -> driver::Connect {
        let (err, r) = self.script.pop_front().unwrap_or((None, 0));
        if let Some(e) = err {
            cx.update(|s| s.error = Some(e.into()));
        }
        match r {
            1 => {
                self.open = true;
                cx.update(|s| {
                    s.connected = true;
                    s.responding = true;
                });
                driver::Connect::Ok
            }
            2 => driver::Connect::Failed,
            _ => driver::Connect::Absent,
        }
    }
    fn is_open(&self) -> bool {
        self.open
    }
    fn release(&mut self) {
        self.open = false;
    }
    fn plug_changed(&mut self) -> bool {
        false
    }
    fn read_all(&mut self, _cx: &Ctx) {}
    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        None
    }
    fn pump(&mut self, _cx: &Ctx) {}
    fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
        Ok(())
    }
}

fn scripted(drivers: Vec<Vec<(Option<&'static str>, u8)>>, st: State) -> Worker {
    let cx = Ctx { shared: Arc::new(Mutex::new(st)), on_event: Box::new(|_, _| {}) };
    let drivers = drivers.into_iter().map(|s| Box::new(Scripted { script: s.into(), open: false }) as Box<dyn Driver>).collect();
    Worker::new(mpsc::channel().1, cx, drivers, Default::default())
}

#[test]
fn scan_error_follows_its_pid() {
    let here = [driver::spirit::CAPS.usb_ids[0]];
    let note = Some("receiver ada, mouse tidak menjawab");
    // seen, seen again, a round the driver skips (Dell's backoff): kept; then the PID is unplugged: the note goes
    let mut w = scripted(vec![vec![(note, 0), (note, 0), (None, 0)]], State::default());
    assert!(!w.connect_with(&here));
    assert_eq!(w.state().error.as_deref(), note);
    assert!(!w.connect_with(&here));
    assert_eq!(w.state().error.as_deref(), note);
    assert!(!w.connect_with(&here));
    assert_eq!(w.state().error.as_deref(), note);
    assert!(!w.connect_with(&[]));
    assert_eq!(w.state().error, None);
    // the mouse answers on a later round: the note does not stay over the connected mouse
    let mut w = scripted(vec![vec![(note, 0), (None, 1)]], State::default());
    assert!(!w.connect_with(&here));
    assert!(w.connect_with(&here));
    assert_eq!(w.state().error, None);
    // one driver's note, another driver opens its mouse in the same round
    let mut w = scripted(vec![vec![(note, 0)], vec![(None, 1)]], State::default());
    assert!(w.connect_with(&here));
    assert_eq!(w.state().error, None);
    // an error from elsewhere (a failed write) is not a scan error: it stays, unplugged or not
    let mut w = scripted(vec![vec![]], State { error: Some("tulis gagal".into()), ..Default::default() });
    assert!(!w.connect_with(&here));
    assert!(!w.connect_with(&[]));
    assert_eq!(w.state().error.as_deref(), Some("tulis gagal"));
    // a scan note replaced by another error is no longer cleared on unplug
    let mut w = scripted(vec![vec![(note, 0)]], State::default());
    assert!(!w.connect_with(&here));
    w.cx.update(|s| s.error = Some("tulis gagal".into()));
    assert!(!w.connect_with(&[]));
    assert_eq!(w.state().error.as_deref(), Some("tulis gagal"));
}

#[test]
fn failed_reconnect_is_not_responding() {
    let here = [driver::spirit::CAPS.usb_ids[0]];
    let was = State { connected: true, responding: true, ..Default::default() };
    let mut w = scripted(vec![vec![(Some("buka gagal"), 2)]], was);
    assert!(!w.connect_with(&here));
    let st = w.state();
    assert!(st.connected && !st.responding);
    assert_eq!(st.error.as_deref(), Some("buka gagal"));
}

/// A mouse on a cable and a receiver, for `Settle`. It answers from `answers_from` tries on; a try that is not answered
/// leaves a wait of its own, as Logitech's, Razer's and Dell's do.
#[derive(Default)]
struct Link {
    tries: usize,
    answers_from: usize,
    /// connect says Ok on a silent receiver (Spirit, Compx, YJX), else Absent and the wait.
    opens_silent: bool,
    waits: bool,
    forgot: usize,
    released: usize,
    /// The open mouse stopped answering.
    silent: bool,
    reads: usize,
    /// The receiver gives the last battery level by itself, linked to the mouse or not (YJX chips).
    battery_alone: bool,
    /// A press of the DPI button not heard yet; drivers take it for an answer.
    pressed: bool,
    /// The next full read panics.
    panics: bool,
    /// What the mouse holds: its first stage.
    dpi: u16,
}

/// (forgot, released, tries) from one lock: two `l.lock()` in one statement wait for each other for ever.
fn counts(l: &Mutex<Link>) -> (usize, usize, usize) {
    let l = l.lock().unwrap();
    (l.forgot, l.released, l.tries)
}

struct Linked(Arc<Mutex<Link>>, bool);

impl Driver for Linked {
    fn caps(&self) -> &'static Caps {
        &driver::spirit::CAPS
    }
    fn connect(&mut self, cx: &Ctx) -> driver::Connect {
        let mut l = self.0.lock().unwrap();
        if l.waits {
            return driver::Connect::Absent;
        }
        l.tries += 1;
        l.silent = l.tries < l.answers_from;
        if l.silent && !l.opens_silent {
            l.waits = true;
            return driver::Connect::Absent;
        }
        self.1 = true;
        let answers = !l.silent;
        cx.update(|s| (s.connected, s.responding) = (true, answers));
        driver::Connect::Ok
    }
    fn is_open(&self) -> bool {
        self.1
    }
    fn release(&mut self) {
        if std::mem::take(&mut self.1) {
            self.0.lock().unwrap().released += 1;
        }
    }
    fn forget_waits(&mut self) {
        let mut l = self.0.lock().unwrap();
        l.waits = false;
        l.forgot += 1;
    }
    fn plug_changed(&mut self) -> bool {
        false // blind to its cable, as hyperx.rs
    }
    fn read_all(&mut self, cx: &Ctx) {
        if std::mem::take(&mut self.0.lock().unwrap().panics) {
            // the worst place: with State locked
            cx.update(|_| panic!("balasan aneh"));
        }
        let mut l = self.0.lock().unwrap();
        l.reads += 1;
        let answers = !l.silent;
        cx.update(|s| {
            s.responding = answers;
            if answers {
                s.settings = Some(crate::protocol::DEFAULT_SETTINGS);
                s.settings.as_mut().unwrap().dpi[0] = l.dpi;
                s.error = None;
            } else {
                s.error = Some("setting kosong".into());
            }
        });
    }
    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        let l = self.0.lock().unwrap();
        (l.battery_alone).then(|| Battery { percent: Some(80), ..Battery::now() })
    }
    fn pump(&mut self, cx: &Ctx) {
        if std::mem::take(&mut self.0.lock().unwrap().pressed) {
            cx.update(|s| s.responding = true);
        }
    }
    fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
        Ok(())
    }
}

const KEYBOARD: &str = r"\\?\hid#vid_1a2c&pid_0e24&mi_00#7&1#{0}";

fn hid_path((v, p): (u16, u16)) -> String {
    format!(r"\\?\hid#vid_{v:04x}&pid_{p:04x}&mi_02#7&1#{{0}}")
}

fn linked(link: Link) -> (Worker, Arc<Mutex<Link>>) {
    let l = Arc::new(Mutex::new(link));
    let mut w = scripted(vec![], State::default());
    w.drivers = vec![Box::new(Linked(l.clone(), false))];
    (w, l)
}

/// What `run` does with the devices, once per second from `from` to `to`: no probe and no usual round. Returns the
/// second the mouse first answered in.
fn seconds(w: &mut Worker, t0: Instant, from: u64, to: u64, paths: &[String]) -> Option<u64> {
    let mut first = None;
    for n in from..=to {
        let now = t0 + Duration::from_secs(n);
        w.plugs(now, paths.to_vec());
        if w.active.is_none() && std::mem::take(&mut w.reconnect) {
            let ids: Vec<_> = paths.iter().filter_map(|p| crate::hid::path_ids(p)).collect();
            if w.connect_with(&ids) {
                w.with(|d, cx| d.read_all(cx));
            }
            w.settle_later(now);
        } else {
            w.settle_tick(now);
        }
        if w.active.is_some() && w.state().responding {
            first = first.or(Some(n));
        }
    }
    first
}

/// Back from the cable to the receiver, whose mouse needs a few tries: read within seconds, whether the driver waits
/// after a silent try (10 to 60 s) or opens the silent receiver.
#[test]
fn cable_to_receiver_is_read_within_seconds() {
    let ids = driver::spirit::CAPS.usb_ids;
    let (cable, both) = (vec![hid_path(ids[0])], vec![hid_path(ids[0]), hid_path(ids[1])]);
    for opens_silent in [false, true] {
        let (mut w, l) = linked(Link { answers_from: 4, opens_silent, ..Default::default() });
        let t0 = Instant::now();
        assert_eq!(seconds(&mut w, t0, 0, 1, &both), None, "the first look only remembers");
        let at = seconds(&mut w, t0, 2, 30, &cable).expect("never read");
        assert!((8..=12).contains(&at), "{at}");
        assert!(w.settle.is_none() && w.state().settings.is_some(), "read: the usual intervals are back");
        assert_eq!(counts(&l).2, 4);
    }
}

/// `seconds` with the regular looks of `run` too.
fn minutes(w: &mut Worker, due: &mut Due, t0: Instant, from: u64, to: u64, paths: &[String]) {
    for n in from..=to {
        seconds(w, t0, n, n, paths);
        w.with(|d, cx| d.pump(cx));
        w.keep_up(t0 + Duration::from_secs(n), due);
    }
}

/// AJ199 Max, 2026-12-24: back from the cable the receiver gives an empty settings block for a while. What the
/// mouse or the receiver says meanwhile (a battery level, the DPI button) is no reason to stop reading the settings:
/// the old ones and the error stayed in the window until the app was started anew.
#[test]
fn a_sign_of_life_does_not_end_the_reading() {
    let ids = driver::spirit::CAPS.usb_ids;
    let (receiver, both) = (vec![hid_path(ids[1])], vec![hid_path(ids[0]), hid_path(ids[1])]);
    // linked again within the quick retries, and long after them (switched off meanwhile)
    for (back, pressed) in [(20, false), (20, true), (200, false), (200, true)] {
        let (mut w, l) = linked(Link { opens_silent: true, battery_alone: true, dpi: 800, ..Default::default() });
        let set = |answers_from, silent, dpi, pressed| {
            let mut l = l.lock().unwrap();
            (l.answers_from, l.silent, l.dpi, l.pressed) = (answers_from, silent, dpi, pressed);
        };
        let t0 = Instant::now();
        let mut due = Due { probe: t0, battery: t0 };
        minutes(&mut w, &mut due, t0, 0, 1, &both);
        assert!(w.connect_with(&ids[..1]));
        minutes(&mut w, &mut due, t0, 2, 10, &both);
        assert_eq!(w.state().settings.unwrap().dpi[0], 800);
        // the cable goes; its receiver is there, the mouse not yet
        set(usize::MAX, true, 800, false);
        minutes(&mut w, &mut due, t0, 11, back, &receiver);
        // the mouse is back, with another DPI
        set(0, false, 1600, pressed);
        minutes(&mut w, &mut due, t0, back + 1, back + 120, &receiver);
        let st = w.state();
        let got = (st.responding, st.error, st.settings.map(|s| s.dpi[0]));
        assert_eq!(got, (true, None, Some(1600)), "back after {back} s, button {pressed}");
    }
}

/// A read that failed while the mouse slept leaves no error behind once it is awake.
#[test]
fn an_error_from_its_sleep_goes_when_it_wakes() {
    let ids = driver::spirit::CAPS.usb_ids;
    let here = vec![hid_path(ids[1])];
    let (mut w, l) = linked(Link { battery_alone: true, dpi: 800, ..Default::default() });
    let t0 = Instant::now();
    let mut due = Due { probe: t0, battery: t0 };
    assert!(w.connect_with(&ids[1..2]));
    w.with(|d, cx| d.read_all(cx));
    minutes(&mut w, &mut due, t0, 0, 5, &here);
    l.lock().unwrap().silent = true;
    w.with(|d, cx| d.read_all(cx)); // "Coba lagi", an app rule
    assert!(w.quick && w.state().error.is_some() && !w.state().responding);
    l.lock().unwrap().silent = false;
    minutes(&mut w, &mut due, t0, 6, 20, &here);
    assert!(w.state().responding && w.state().error.is_none());
}

/// Settings that stay unread: the mouse is opened anew now and then. One that was read and sleeps is left alone.
#[test]
fn a_mouse_never_read_is_opened_anew() {
    let ids = driver::spirit::CAPS.usb_ids;
    let here = vec![hid_path(ids[1])];
    for read_once in [false, true] {
        let (mut w, l) = linked(Link { opens_silent: true, answers_from: if read_once { 0 } else { usize::MAX }, ..Default::default() });
        let t0 = Instant::now();
        let mut due = Due { probe: t0, battery: t0 };
        assert!(w.connect_with(&ids[1..2]));
        w.with(|d, cx| d.read_all(cx));
        l.lock().unwrap().silent = true;
        w.cx.update(|s| s.responding = false);
        minutes(&mut w, &mut due, t0, 0, 100, &here);
        let (_, released, tries) = counts(&l);
        assert_eq!((released, tries), if read_once { (0, 1) } else { (3, 4) }, "read once: {read_once}");
    }
}

/// A driver that panics does not end the worker: the mouse is opened and read again.
#[test]
fn a_panic_is_survived() {
    let ids = driver::spirit::CAPS.usb_ids;
    let (mut w, l) = linked(Link { dpi: 800, ..Default::default() });
    assert!(w.connect_with(&ids[..1]));
    l.lock().unwrap().panics = true;
    assert!(w.guarded(|w| w.with(|d, cx| d.read_all(cx))).is_none());
    assert!(w.active.is_none() && w.reconnect && !w.state().responding && counts(&l).1 == 1);
    assert_eq!(seconds(&mut w, Instant::now(), 0, 1, &[hid_path(ids[0])]), Some(0));
    assert_eq!(w.state().settings.unwrap().dpi[0], 800);
}

/// Any driver, also one that is blind to its cable: its device is let go once it is pulled out.
#[test]
fn a_pulled_device_is_let_go() {
    struct Holds(Option<crate::hid::Device>);
    impl Driver for Holds {
        fn caps(&self) -> &'static Caps {
            &driver::spirit::CAPS
        }
        fn connect(&mut self, cx: &Ctx) -> driver::Connect {
            self.0 = crate::hid::all_paths().first().and_then(|p| crate::hid::Device::open(p).ok());
            cx.update(|s| (s.connected, s.responding) = (self.0.is_some(), true));
            if self.0.is_some() { driver::Connect::Ok } else { driver::Connect::Absent }
        }
        fn is_open(&self) -> bool {
            self.0.is_some()
        }
        fn release(&mut self) {
            self.0 = None;
        }
        fn plug_changed(&mut self) -> bool {
            false
        }
        fn read_all(&mut self, _cx: &Ctx) {}
        fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
            None
        }
        fn pump(&mut self, _cx: &Ctx) {}
        fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
            Ok(())
        }
    }
    let ids = driver::spirit::CAPS.usb_ids;
    let c = crate::hid::Collection { page: 0xFF01, usage: 0x10, in_len: 65, out_len: 65, feature_len: 0 };
    let r = crate::replay::made(ids[0].0, ids[0].1, &[c], |_, _| vec![]);
    let mut w = scripted(vec![], State::default());
    w.drivers = vec![Box::new(Holds(None))];
    let cable = crate::hid::all_paths();
    let both = vec![cable[0].clone(), hid_path(ids[1])];
    w.plugs(Instant::now(), both.clone());
    assert!(w.connect_with(&ids[..1]) && crate::hid::is_open(&[&cable[0]]));
    // the receiver goes: the open cable stays
    w.plugs(Instant::now(), cable.clone());
    assert!(w.active.is_some());
    w.plugs(Instant::now(), both);
    w.plugs(Instant::now(), vec![hid_path(ids[1])]);
    assert!(w.active.is_none() && w.reconnect && !crate::hid::is_open(&[&cable[0]]));
    drop(r);
}

/// Waits go when a device of ours comes or goes, and only then.
#[test]
fn waits_are_forgotten_only_on_a_change() {
    let here = vec![hid_path(driver::spirit::CAPS.usb_ids[0])];
    let (mut w, l) = linked(Link { waits: true, answers_from: 1, ..Default::default() });
    let t0 = Instant::now();
    seconds(&mut w, t0, 0, 20, &here);
    assert_eq!(counts(&l), (0, 0, 0));
    seconds(&mut w, t0, 21, 40, &[here[0].clone(), KEYBOARD.into()]);
    assert!(counts(&l).0 == 0 && w.settle.is_none(), "a keyboard is not ours");
    // the same id on a second path (a mouse whose cable and receiver share one) counts too
    let more = vec![here[0].clone(), here[0].replace("mi_02", "mi_01")];
    assert_eq!(seconds(&mut w, t0, 41, 50, &more), Some(41));
    assert!(counts(&l).0 > 0);
}

/// The cable came in while the receiver is open: the mouse is silent there now, so it is opened again. One that keeps
/// answering is never let go, and neither is a sleeping one while nothing is plugged in.
#[test]
fn a_silent_open_mouse_is_opened_again_after_a_change() {
    let ids = driver::spirit::CAPS.usb_ids;
    let (one, both) = (vec![hid_path(ids[0])], vec![hid_path(ids[0]), hid_path(ids[1])]);
    let open = || {
        let (mut w, l) = linked(Link::default());
        assert!(w.connect_with(&ids[..1]));
        w.with(|d, cx| d.read_all(cx));
        (w, l, Instant::now())
    };
    let (mut w, l, t0) = open();
    seconds(&mut w, t0, 0, 1, &one);
    l.lock().unwrap().silent = true;
    seconds(&mut w, t0, 2, 20, &both);
    let (_, released, tries) = counts(&l);
    assert_eq!((released, tries), (1, 2));
    assert!(w.state().responding && w.settle.is_none());

    let (mut w, l, t0) = open();
    seconds(&mut w, t0, 0, 1, &one);
    seconds(&mut w, t0, 2, 20, &both);
    seconds(&mut w, t0, 21, 40, &[both[0].clone(), both[1].clone(), KEYBOARD.into()]);
    assert_eq!(counts(&l).1, 0, "it answers");
    assert!(w.settle.is_none() && l.lock().unwrap().reads < 8);

    let (mut w, l, t0) = open();
    l.lock().unwrap().silent = true;
    w.cx.update(|s| s.responding = false);
    seconds(&mut w, t0, 0, 60, &one);
    seconds(&mut w, t0, 61, 80, &[one[0].clone(), KEYBOARD.into()]);
    assert_eq!(counts(&l), (0, 0, 1), "asleep, nothing of ours changed");
}

/// A mouse that never answers is asked quickly for `SETTLE_FOR` only.
#[test]
fn the_quick_retries_end() {
    let ids = driver::spirit::CAPS.usb_ids;
    let (mut w, l) = linked(Link { answers_from: usize::MAX, ..Default::default() });
    let t0 = Instant::now();
    seconds(&mut w, t0, 0, 1, &[hid_path(ids[0]), hid_path(ids[1])]);
    let one = [hid_path(ids[0])];
    seconds(&mut w, t0, 2, 50, &one);
    assert!(w.settle.is_none());
    let had = counts(&l);
    assert!((10..=20).contains(&had.2), "{had:?}");
    seconds(&mut w, t0, 51, 120, &one);
    assert_eq!(counts(&l), had);
}

/// Sets every reading in connect(), some with the very value the mouse before had; then answers `answer`.
struct Fills(fn() -> driver::Connect, bool, State);

impl Driver for Fills {
    fn caps(&self) -> &'static Caps {
        &driver::spirit::CAPS
    }
    fn connect(&mut self, cx: &Ctx) -> driver::Connect {
        let v = self.2.clone();
        cx.update(|s| (s.firmware, s.settings, s.buttons) = (v.firmware, v.settings, v.buttons));
        // a later step of the same connect finds what the first one set, and nothing of the other mouse
        cx.update(|s| {
            assert_eq!((s.firmware.is_some(), s.stored.is_some()), (self.2.firmware.is_some(), false));
            (s.stored, s.battery, s.light, s.profile) = (v.stored, v.battery, v.light, v.profile);
        });
        self.1 = matches!((self.0)(), driver::Connect::Ok);
        (self.0)()
    }
    fn is_open(&self) -> bool {
        self.1
    }
    fn release(&mut self) {}
    fn plug_changed(&mut self) -> bool {
        false
    }
    fn read_all(&mut self, _cx: &Ctx) {}
    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        None
    }
    fn pump(&mut self, _cx: &Ctx) {}
    fn apply_settings(&mut self, _cx: &Ctx, _new: Settings) -> Result<(), String> {
        Ok(())
    }
}

#[test]
fn empty_firmware_texts_and_zero_dpi_are_unknown() {
    let fw = |model: &str, max_dpi| Some(Firmware { name: String::new(), receiver: String::new(), mouse: String::new(), model: model.into(), max_dpi });
    let caps = driver::spirit::CAPS.clone();
    let st = State { caps: Some(caps.clone()), firmware: fw("", 0), ..Default::default() };
    assert_eq!((st.model_name(), st.told_max_dpi()), (caps.name, None));
    assert_eq!(State { caps: None, ..st.clone() }.model_name(), "Mouse");
    assert_eq!(State { firmware: None, ..st.clone() }.told_max_dpi(), None);
    let st = State { firmware: fw("Spirit 3315", 16000), ..st };
    assert_eq!((st.model_name(), st.told_max_dpi()), ("Spirit 3315", Some(16000)));
}

#[test]
fn readings_set_in_connect_stay_and_the_old_ones_go() {
    use crate::protocol::{DEFAULT_BUTTONS, DEFAULT_SETTINGS};
    let full = |name: &str| State {
        firmware: Some(Firmware { name: name.into(), receiver: String::new(), mouse: String::new(), model: name.into(), max_dpi: 1 }),
        settings: Some(DEFAULT_SETTINGS),
        buttons: Some(DEFAULT_BUTTONS),
        stored: Some(driver::Stored { rev: 1, name: name.into(), enabled: vec![true], gshift: DEFAULT_BUTTONS }),
        battery: bat(Some(61), false),
        light: Some(Default::default()),
        profile: Some(2),
        ..Default::default()
    };
    let shown = |s: &State| {
        let name = s.firmware.as_ref().map(|f| f.name.clone());
        let stored = s.stored.as_ref().map(|s| s.name.clone());
        (name, s.settings.clone(), s.buttons, stored, s.battery.clone(), s.light.clone(), s.profile)
    };
    let here = [driver::spirit::CAPS.usb_ids[0]];
    let other = || State { caps: Some(driver::compx::CAPS_SPIRIT_PRO.clone()), ..full("lama") };
    let run = |was: State, sets: State, answer: fn() -> driver::Connect| {
        let mut w = scripted(vec![], was);
        w.drivers.push(Box::new(Fills(answer, false, sets)));
        let ok = w.connect_with(&here);
        assert_eq!(ok, matches!(answer(), driver::Connect::Ok));
        w.state()
    };
    let ok = || driver::Connect::Ok;
    // another mouse before, and none yet (app start)
    for was in [other(), State::default()] {
        assert_eq!(shown(&run(was, full("baru"), ok)), shown(&full("baru")));
    }
    // it sets nothing: nothing of the other mouse stays
    assert_eq!(shown(&run(other(), State::default(), ok)), shown(&State::default()));
    // the same mouse again: what it does not set is kept, except the settings, which are read anew
    let same = || State { caps: Some(driver::spirit::CAPS.clone()), ..full("lama") };
    assert_eq!(shown(&run(same(), State::default(), ok)), shown(&State { settings: None, ..full("lama") }));
    assert_eq!(shown(&run(same(), full("baru"), ok)), shown(&full("baru")));
    // no mouse opened: as it was
    for answer in [(|| driver::Connect::Absent) as fn() -> _, || driver::Connect::Failed] {
        let st = run(other(), State::default(), answer);
        assert_eq!((shown(&st), st.caps.map(|c| c.id)), (shown(&full("lama")), Some(driver::compx::CAPS_SPIRIT_PRO.id)));
    }
    // the first sets everything and fails, the second opens and sets nothing
    let mut w = scripted(vec![], other());
    w.drivers.push(Box::new(Fills(|| driver::Connect::Failed, false, full("gagal"))));
    w.drivers.push(Box::new(Fills(ok, false, State::default())));
    assert!(w.connect_with(&here));
    assert_eq!(shown(&w.state()), shown(&State::default()));
}

#[test]
fn a_round_is_kept_for_the_report() {
    let c = &driver::spirit::CAPS;
    let here = [c.usb_ids[0]];
    let last = |w: &Worker| -> Vec<(Tried, Option<String>)> { w.round.lock().unwrap().clone().unwrap().into_iter().map(|t| (t.result, t.error)).collect() };
    let e = |s: &str| Some(s.to_string());
    // failed with a reason, failed without one, absent with one
    let mut w = scripted(vec![vec![(Some("akses ditolak"), 2)], vec![(None, 2)], vec![(Some("tidur"), 0), (Some("tidur"), 0)]], State::default());
    assert!(w.round.lock().unwrap().is_none());
    assert!(!w.connect_with(&here));
    assert_eq!(last(&w), [(Tried::Failed, e("akses ditolak")), (Tried::Failed, None), (Tried::Absent, e("tidur"))]);
    // the next round replaces it; the same reason again is still that driver's
    assert!(!w.connect_with(&here));
    assert_eq!(last(&w), [(Tried::Absent, None), (Tried::Absent, None), (Tried::Absent, e("tidur"))]);
    // nothing plugged in: nothing was tried
    assert!(!w.connect_with(&[]));
    assert!(last(&w).is_empty());
    // an error from elsewhere is not a driver's reason
    let mut w = scripted(vec![vec![(None, 2)]], State { error: e("tulis gagal"), ..Default::default() });
    assert!(!w.connect_with(&here));
    assert_eq!(last(&w), [(Tried::Failed, None)]);
    // held by an official app: not asked, and named
    let mut w = scripted(vec![vec![(None, 1)]], State::default());
    w.apps = vec![c];
    assert!(!w.connect_with(&here));
    assert_eq!(last(&w), [(Tried::Blocked("SPIRIT"), None)]);
    assert!(!w.connect_with(&[]));
    assert!(last(&w).is_empty());
    // one opens: the later one is plugged in but not asked
    let mut w = scripted(vec![vec![(Some("x"), 2)], vec![(None, 1)], vec![(None, 1)]], State::default());
    assert!(w.connect_with(&here));
    assert_eq!(last(&w), [(Tried::Failed, e("x")), (Tried::Ok, None), (Tried::NotAsked, None)]);
}
