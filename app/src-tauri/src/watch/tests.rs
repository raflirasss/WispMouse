use super::*;
use crate::protocol::Battery;

fn st(stage: u8, rate: u8, pct: Option<u8>, charging: bool) -> State {
    State {
        connected: true,
        responding: true,
        battery: Some(Battery { percent: pct, charging, ..Battery::now() }),
        settings: Some(Settings {
            rate_idx: rate,
            dpi_count: 6,
            active_stage: stage,
            dpi: crate::protocol::stages([400, 800, 1600, 3200, 6400, 12000]),
            scroll_reversed: false,
            debounce_ms: 8,
            extras: Default::default(),
        }),
        caps: Some(crate::driver::spirit::CAPS.clone()),
        ..Default::default()
    }
}

#[test]
fn popups() {
    let mut o = Observer::default();
    assert_eq!(o.on_state(&st(3, 4, Some(50), false)), None); // first state: nothing
    assert_eq!(o.on_state(&st(2, 4, Some(50), false)).unwrap().value, "800 DPI");
    assert_eq!(o.on_state(&st(2, 3, Some(50), false)).unwrap().value, "500 Hz");
    assert_eq!(o.on_state(&st(2, 3, Some(20), false)).unwrap().kind, Kind::Warn);
    assert_eq!(o.on_state(&st(2, 3, Some(19), false)), None); // warned once per threshold
    assert_eq!(o.on_state(&st(2, 3, Some(10), false)).unwrap().kind, Kind::Warn);
    assert_eq!(o.on_state(&st(2, 3, Some(80), true)).unwrap().value, "80%");
    assert_eq!(o.on_state(&st(2, 3, Some(95), true)), None);
    assert_eq!(o.on_state(&st(2, 3, Some(100), true)).unwrap().kind, Kind::Full);
    assert_eq!(o.on_state(&st(2, 3, Some(100), true)), None); // once per charge
    assert_eq!(o.on_state(&st(2, 3, Some(100), false)).unwrap().kind, Kind::Uncharge); // lifted off the dock
    assert_eq!(o.on_state(&st(2, 3, Some(100), false)), None);
    assert_eq!(o.on_state(&st(2, 3, Some(100), true)).unwrap().kind, Kind::Charge); // plugged again
    assert_eq!(o.on_state(&st(2, 3, Some(100), true)).unwrap().kind, Kind::Full);
}

#[test]
fn custom_thresholds() {
    let mut o = Observer { low: [30, 0], full_at: 80, ..Default::default() };
    assert_eq!(o.on_state(&st(3, 4, Some(50), false)), None);
    assert_eq!(o.on_state(&st(3, 4, Some(30), false)).unwrap().kind, Kind::Warn); // own threshold
    assert_eq!(o.on_state(&st(3, 4, Some(10), false)), None); // second threshold off
    assert_eq!(o.on_state(&st(3, 4, Some(70), true)).unwrap().kind, Kind::Charge);
    let m = o.on_state(&st(3, 4, Some(80), true)).unwrap();
    assert_eq!((m.kind, m.value.as_str()), (Kind::Full, "80%")); // "charged enough" at 80 %
}

#[test]
fn plug_popups() {
    let mut o = Observer::default();
    let on = st(3, 4, Some(50), false);
    let off = State { connected: false, ..on.clone() };
    assert_eq!(o.on_state(&on), None); // app start: no popup
    assert_eq!(o.on_state(&off).unwrap().kind, Kind::Link(false));
    assert_eq!(o.on_state(&off), None);
    assert_eq!(o.on_state(&on).unwrap().kind, Kind::Link(true));
    // the official app taking the mouse over is not a plug event
    let official = State { connected: false, official_app: true, ..on.clone() };
    assert_eq!(o.on_state(&official), None);
}

#[test]
fn battery_saver() {
    let mut r = None;
    assert_eq!(saver_step(&st(1, 4, Some(50), false), true, false, &mut r), None);
    assert_eq!(saver_step(&st(1, 4, Some(20), false), false, false, &mut r), None); // switched off
    assert_eq!(saver_step(&st(1, 4, Some(20), false), true, true, &mut r), None); // game running
    assert_eq!(saver_step(&st(1, 3, Some(20), false), true, false, &mut r), None); // already 500 Hz
    assert_eq!(saver_step(&st(1, 4, Some(20), false), true, false, &mut r), Some(3));
    assert_eq!(r, Some(4));
    assert_eq!(saver_step(&st(1, 3, Some(15), false), true, false, &mut r), None); // once
    assert_eq!(saver_step(&st(1, 3, Some(15), true), true, false, &mut r), Some(4)); // charging: back
    assert_eq!(r, None);
    // the user picked another polling meanwhile: leave it alone
    let mut r = Some(4);
    assert_eq!(saver_step(&st(1, 2, Some(40), true), true, false, &mut r), None);
    assert_eq!(r, None);
}

#[test]
fn saver_waits_off_the_cable() {
    let cable = |rate, pct, charging| State { mode: Some("Kabel USB".into()), ..st(1, rate, pct, charging) };
    let dongle = |rate, pct, charging| State { mode: Some("Dongle".into()), ..st(1, rate, pct, charging) };
    let mut r = None;
    assert_eq!(saver_step(&dongle(4, Some(20), false), true, false, &mut r), Some(3));
    // on the cable the mouse reports a fixed 1000 Hz while charging: the restore stays
    assert_eq!(saver_step(&cable(4, Some(30), true), true, false, &mut r), None);
    assert_eq!(r, Some(4));
    // nor does the cable start the saver
    let mut none = None;
    assert_eq!(saver_step(&cable(4, Some(10), false), true, false, &mut none), None);
    assert_eq!(none, None);
    // back on the dongle, still low and not charging: keep 500 Hz
    assert_eq!(saver_step(&dongle(3, Some(20), false), true, false, &mut r), None);
    assert_eq!(r, Some(4));
    // back on the dongle after charging on the cable: 1000 Hz again
    assert_eq!(saver_step(&dongle(3, Some(80), false), true, false, &mut r), Some(4));
    assert_eq!(r, None);
}

#[test]
fn preset_stage_0_keeps_the_mouse_stage() {
    let cur = st(2, 4, None, false);
    let mut p = Preset { name: "p".into(), settings: cur.settings.clone().unwrap(), buttons: [[0x20, 1, 0, 0]; 8], driver: String::new(), light: None, own_buttons: true, rate_hz: None, own_rate: true };
    p.settings.active_stage = 0;
    let mut cs = cur.settings.clone().unwrap();
    cs.active_stage = 2;
    assert_eq!(merge(&p, &cs, &[[0x20, 1, 0, 0]; 8], &crate::protocol::REMAPPABLE, false).0.active_stage, 2);
    cs.active_stage = 0;
    assert_eq!(merge(&p, &cs, &[[0x20, 1, 0, 0]; 8], &crate::protocol::REMAPPABLE, false).0.active_stage, 0);
    p.settings.active_stage = 9;
    assert_eq!(merge(&p, &cs, &[[0x20, 1, 0, 0]; 8], &crate::protocol::REMAPPABLE, false).0.active_stage, cs.dpi_count);
}

#[test]
fn other_mouse_keeps_its_extras_and_buttons() {
    let mut cur = st(2, 4, Some(50), false);
    cur.caps = Some(crate::driver::irisv2::CAPS.clone());
    let mut s = cur.settings.clone().unwrap();
    s.extras.insert("performance".into(), 0);
    cur.settings = Some(s);
    cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
    // a preset saved on a Spirit (old file: no driver) with its own extras and buttons
    let mut p = Preset { name: "p".into(), settings: st(1, 3, None, false).settings.unwrap(), buttons: [[0x20, 1, 0, 0]; 8], driver: String::new(), light: None, own_buttons: true, rate_hz: None, own_rate: true };
    p.settings.extras.insert("sleep".into(), 5);
    fit_to_mouse(&p.driver, None, true, &cur, &mut p.settings, &mut p.buttons, &mut None).unwrap();
    let (s, b) = merge(&p, cur.settings.as_ref().unwrap(), cur.buttons.as_ref().unwrap(), &crate::protocol::REMAPPABLE, false);
    assert_eq!(s.extras, cur.settings.as_ref().unwrap().extras);
    assert_eq!((s.rate_idx, s.active_stage), (3, 1)); // the shared settings still apply
    assert_eq!(b, [[0x20, 9, 0, 0]; 8]);
    // same model: the preset's extras and buttons apply
    let mut p2 = Preset { driver: "iris-v2".into(), ..p.clone() };
    p2.settings.extras.insert("sleep".into(), 5);
    p2.buttons = [[0x20, 1, 0, 0]; 8];
    let (mut s2, mut b2) = (p2.settings.clone(), p2.buttons);
    fit_to_mouse(&p2.driver, None, true, &cur, &mut s2, &mut b2, &mut None).unwrap();
    assert_eq!((s2.extras.get("sleep"), b2), (Some(&5), [[0x20, 1, 0, 0]; 8]));
    // another model without readings yet: refused instead of sending foreign values
    let empty = State { settings: None, ..cur.clone() };
    assert!(fit_to_mouse("spirit", None, true, &empty, &mut s2, &mut b2, &mut None).is_err());
    assert!(fit_to_mouse("iris-v2", None, true, &empty, &mut s2, &mut b2, &mut None).is_ok());
    // old Spirit-only file ("") on a Spirit: same model, its own extras and buttons stay
    let spirit = State { settings: None, ..st(1, 4, None, false) };
    assert!(fit_to_mouse("", None, true, &spirit, &mut s2, &mut b2, &mut None).is_ok());
    assert_eq!((s2.extras.get("sleep"), b2), (Some(&5), [[0x20, 1, 0, 0]; 8]));
}

#[test]
fn charging_on_the_cable_without_the_flag() {
    // dell / logitech style: the cable is in, the reading says charging:false
    let mut o = Observer::default();
    let off = st(3, 4, Some(60), false);
    let cable = State { cable: true, ..off.clone() };
    assert_eq!(o.on_state(&off), None);
    assert_eq!(o.on_state(&cable).unwrap().kind, Kind::Charge);
    let full = State { cable: true, ..st(3, 4, Some(100), false) };
    assert_eq!(o.on_state(&full).unwrap().kind, Kind::Full);
    assert_eq!(o.on_state(&st(3, 4, Some(100), false)).unwrap().kind, Kind::Uncharge);
    // the saver treats the cable as charging too
    let mut r = Some(4);
    assert_eq!(saver_step(&State { cable: true, ..st(1, 3, Some(15), false) }, true, false, &mut r), Some(4));
}

#[test]
fn unknown_dpi_on_the_same_stage_is_no_popup() {
    let mut o = Observer::default();
    let a = st(2, 4, Some(50), false);
    let mut unknown = a.clone();
    unknown.settings.as_mut().unwrap().dpi[1] = 0;
    assert_eq!(o.on_state(&a), None);
    assert_eq!(o.on_state(&unknown), None); // stage 2 stays, its DPI became unreadable
    // a new stage whose DPI is unknown still pops up, as "? DPI"
    let mut s3 = unknown.clone();
    let set = s3.settings.as_mut().unwrap();
    set.active_stage = 3;
    set.dpi[2] = 0;
    assert_eq!(o.on_state(&s3).unwrap().value, "? DPI");
}

#[test]
fn saver_needs_both_rates_on_this_connection() {
    let limited = |rates: Vec<u16>| State {
        limits: Some(crate::driver::Limits { rates_hz: Some(rates), ..Default::default() }),
        ..st(1, 4, Some(20), false)
    };
    let mut r = None;
    assert_eq!(saver_step(&limited(vec![1000]), true, false, &mut r), None);
    assert_eq!(r, None);
    assert_eq!(saver_step(&limited(vec![500, 1000]), true, false, &mut r), Some(3));
    // a pending restore waits while the connection does not take the rates
    let mut r = Some(4);
    assert_eq!(saver_step(&State { battery: Some(Battery { percent: Some(80), charging: true, ..Battery::now() }), ..limited(vec![1000]) }, true, false, &mut r), None);
    assert_eq!(r, Some(4));
}

fn preset(driver: &str, s: Settings) -> Preset {
    Preset { name: "p".into(), settings: s, buttons: [[0x20, 1, 0, 0]; 8], driver: driver.into(), light: None, own_buttons: true, rate_hz: None, own_rate: true }
}

fn exact(hz: u16) -> crate::driver::StoredHz {
    crate::driver::StoredHz { hz, exact: true }
}

/// 1.0.7 stored the Hz of the driver's static list next to the index into the list of the mouse. The files it wrote for
/// an MCHOSE without 125 Hz and a Vancer still give the polling they were saved with: preset, history and per-app rule.
#[test]
fn polling_saved_by_1_0_7() {
    // (caps id, list of the mouse, saved index, Hz 1.0.7 wrote, real Hz)
    let vancer: &'static [u16] = &[500, 1000, 2000, 4000, 8000];
    let mchose: &'static [u16] = &[500, 1000, 2000, 4000, 8000];
    for (id, list, idx, wrote, real) in [
        ("mchose", mchose, 3u8, 1000u16, 2000u16), ("mchose", mchose, 1, 125, 500), ("mchose", mchose, 4, 2000, 4000),
        ("lamzu", vancer, 2, 250, 1000), ("lamzu", vancer, 4, 1000, 4000),
    ] {
        assert_eq!(crate::driver::rate_hz_of(id, idx), Some(wrote), "{id}: what 1.0.7 wrote");
        let mut cur = st(2, 1, Some(50), false);
        cur.buttons = Some([[0x20, 1, 0, 0]; 8]);
        let mut c = cur.caps.clone().unwrap();
        (c.id, c.rates_hz) = (id, list);
        cur.caps = Some(c);
        let set = Settings { rate_idx: idx, ..cur.settings.clone().unwrap() };
        let b = [[0x20, 1, 0, 0]; 8];
        let old = serde_json::json!({
            "presets": [{ "name": "p", "settings": set, "buttons": b, "driver": id, "own_buttons": true, "rate_hz": wrote }],
            "rule_restore": [set, b], "rule_restore_driver": id, "rule_restore_own": true, "rule_restore_hz": wrote,
        });
        let hz_after = |h: Option<crate::driver::StoredHz>, s: &Settings| {
            let (mut s, mut b) = (s.clone(), b);
            fit_to_mouse(id, h, true, &cur, &mut s, &mut b, &mut None).unwrap();
            cur.hz_of(s.rate_idx)
        };
        // loaded, saved and loaded again
        let mut p: crate::prefs::Prefs = serde_json::from_value(old).unwrap();
        for _ in 0..2 {
            p.update_loaded();
            assert_eq!(hz_after(p.presets[0].stored_hz(), &p.presets[0].settings), Some(real), "{id} preset");
            assert!(!p.rule_restore_own_rate);
            let r = p.rule_restore_hz.map(|hz| crate::driver::StoredHz { hz, exact: p.rule_restore_own_rate });
            assert_eq!(hz_after(r, &p.rule_restore.as_ref().unwrap().0), Some(real), "{id} rule");
            p = serde_json::from_value(serde_json::to_value(&p).unwrap()).unwrap();
        }
        let path = std::env::temp_dir().join(format!("wispmouse-undo107-{}-{id}-{idx}.json", std::process::id()));
        let h = serde_json::json!([{ "t": 1, "settings": set, "buttons": b, "driver": id, "own_buttons": true, "rate_hz": wrote }]);
        std::fs::write(&path, h.to_string()).unwrap();
        let u = crate::undo::Undo::load(path.clone()).get(0).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(hz_after(u.stored_hz(), &u.settings), Some(real), "{id} history");

        // saved now at 8000 Hz, which the driver's static list may not have: survives a restart
        let new = Preset { settings: Settings { rate_idx: 5, ..set.clone() }, rate_hz: cur.hz_of(5), ..preset(id, set.clone()) };
        let mut q = crate::prefs::Prefs { presets: vec![new], ..Default::default() };
        for _ in 0..2 {
            q = serde_json::from_value(serde_json::to_value(&q).unwrap()).unwrap();
            q.update_loaded();
        }
        assert_eq!(hz_after(q.presets[0].stored_hz(), &q.presets[0].settings), Some(8000));
    }
}

/// Same mouse, another list (its model or receiver changed): the stored Hz counts, not the position in the list.
#[test]
fn stored_hz_beats_the_index() {
    let mut cur = st(2, 1, Some(50), false);
    cur.caps.as_mut().unwrap().rates_hz = &[500, 1000, 2000];
    let fit = |idx, hz: Option<u16>| {
        let mut s = Settings { rate_idx: idx, ..cur.settings.clone().unwrap() };
        let mut b = [[0x20, 1, 0, 0]; 8];
        fit_to_mouse("spirit", hz.map(exact), true, &cur, &mut s, &mut b, &mut None).map(|_| s.rate_idx)
    };
    assert_eq!(fit(4, Some(1000)), Ok(2));
    assert_ne!(fit(7, Some(8000)), Ok(7), "never the position");
}

#[test]
fn fit_issue_mirrors_the_window() {
    let cur = st(2, 4, Some(50), false); // Spirit: 6 stages, 125..1000 Hz
    let base = cur.settings.clone().unwrap();
    let fits = |s: &Settings, d: &str| fit_issue(s, d, &cur);
    assert_eq!(fits(&base, "spirit"), None);
    // stage count
    assert!(fits(&Settings { dpi_count: 4, ..base.clone() }, "spirit").unwrap().contains("stage DPI"));
    // DPI out of range / off step; the value the mouse already holds passes
    let mut s = base.clone();
    s.dpi[0] = 30000;
    assert!(fits(&s, "spirit").unwrap().contains("30000"));
    // rate index beyond the list, or not taken over this connection
    assert!(fits(&Settings { rate_idx: 9, ..base.clone() }, "spirit").unwrap().contains("polling"));
    let cable = State { limits: Some(crate::driver::Limits { rates_hz: Some(vec![1000]), ..Default::default() }), ..cur.clone() };
    assert!(fit_issue(&Settings { rate_idx: 3, ..base.clone() }, "spirit", &cable).is_some());
    assert_eq!(fit_issue(&base, "spirit", &cable), None);
    // 0 = KEEP on the same model
    let mut keep = base.clone();
    keep.dpi[3] = 0;
    keep.rate_idx = 0;
    assert_eq!(fits(&keep, "spirit"), None);
    // ... but from another model it is refused unless filled from this mouse first
    assert!(fits(&keep, "razer").is_some());
    // debounce outside the mouse's range
    assert!(fits(&Settings { debounce_ms: 99, ..base.clone() }, "spirit").unwrap().contains("debounce"));
    // debounce 255 (unreadable, kept): fine from this model, refused from another unless this mouse has 255 too
    assert_eq!(fits(&Settings { debounce_ms: DEB_KEEP, ..base.clone() }, "spirit"), None);
    assert!(fits(&Settings { debounce_ms: DEB_KEEP, ..base.clone() }, "razer").unwrap().contains("tidak terbaca"));
    // a mouse without debounce ignores the stored value
    let mut nodeb = cur.clone();
    nodeb.caps = cur.caps.clone().map(|c| crate::driver::Caps { debounce_max: 0, ..c });
    assert_eq!(fit_issue(&Settings { debounce_ms: 8, ..base.clone() }, "razer", &nodeb), None);
    // a driver that refuses every write takes no preset, not even one that equals the mouse
    let mut ro = cur.clone();
    ro.caps.as_mut().unwrap().onboard.read_only = true;
    assert_eq!(fit_issue(&base, "spirit", &ro).as_deref(), Some("mouse ini hanya bisa dibaca"));
    // nothing read yet: no verdict (the caller refuses on its own)
    assert_eq!(fit_issue(&base, "spirit", &State { settings: None, ..cur.clone() }), None);
    // a mouse that does not tell its highest DPI (0): the caps' limit counts, both ways
    let c = cur.caps.clone().unwrap();
    let fw = crate::protocol::Firmware { name: String::new(), receiver: String::new(), mouse: String::new(), model: String::new(), max_dpi: 0 };
    let quiet = State { firmware: Some(fw), limits: None, ..cur.clone() };
    let at = |d: u16| Settings { dpi: { let mut v = base.dpi; v[0] = d; v }, ..base.clone() };
    assert_ne!(quiet.settings.as_ref().unwrap().dpi[0], c.dpi_max);
    assert_eq!(fit_issue(&at(c.dpi_max), "spirit", &quiet), None);
    assert!(fit_issue(&at(c.dpi_max + c.dpi_step), "spirit", &quiet).is_some());
}

#[test]
fn other_mouse_unknowns_become_this_mouses_values() {
    let mut cur = st(2, 4, Some(50), false);
    cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
    // a Razer preset: rate and stage 4 unknown there
    let mut s = cur.settings.clone().unwrap();
    s.rate_idx = 0;
    s.dpi[3] = 0;
    s.active_stage = 0;
    let mut p = preset("razer", s);
    fit_to_mouse(&p.driver, None, true, &cur, &mut p.settings, &mut p.buttons, &mut None).unwrap();
    let has = cur.settings.as_ref().unwrap();
    assert_eq!((p.settings.rate_idx, p.settings.dpi[3], p.settings.active_stage), (has.rate_idx, has.dpi[3], has.active_stage));
    // the same model keeps its zeros (KEEP for its driver)
    let mut s = has.clone();
    s.rate_idx = 0;
    let mut same = preset("spirit", s);
    fit_to_mouse(&same.driver, None, true, &cur, &mut same.settings, &mut same.buttons, &mut None).unwrap();
    assert_eq!(same.settings.rate_idx, 0);
    // a preset this mouse cannot take is refused before anything is sent
    let mut bad = preset("spirit", Settings { dpi_count: 3, ..has.clone() });
    assert!(fit_to_mouse(&bad.driver, None, true, &cur, &mut bad.settings, &mut bad.buttons, &mut None).is_err());
}

/// Mice number their rates differently: a setup from another mouse is matched by Hz.
#[test]
fn polling_from_another_mouse_goes_by_hz() {
    let mut cur = st(2, 1, Some(50), false); // Spirit at 125 Hz
    cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
    let rate = |driver: &str, idx: u8| {
        let mut p = preset(driver, Settings { rate_idx: idx, ..cur.settings.clone().unwrap() });
        fit_to_mouse(&p.driver, None, true, &cur, &mut p.settings, &mut p.buttons, &mut None).unwrap();
        p.settings.rate_idx
    };
    assert_eq!((rate("razer", 2), rate("razer", 3)), (3, 4)); // 500 and 1000 Hz
    assert_eq!(rate("razer", 5), 1); // 4000 Hz: the Spirit keeps its own
    assert_eq!(rate("razer-basilisk", 3), 4);
    assert_eq!(rate("spirit", 3), 3);
}

#[test]
fn a_reread_is_quiet_about_settings_only() {
    let mut o = Observer::default();
    assert_eq!(o.on_state(&st(3, 4, Some(50), false)), None);
    let woke = st(1, 2, Some(50), false); // other stage and polling after it was switched off
    o.skip_settings(&woke);
    assert_eq!(o.on_state(&woke), None);
    let low = st(2, 4, Some(5), false);
    o.skip_settings(&low);
    assert_eq!(o.on_state(&low).unwrap().kind, Kind::Warn);
    assert_eq!(o.on_state(&st(3, 4, Some(5), false)).unwrap().kind, Kind::Dpi); // the user again
}

/// What the source mouse cannot set is a stand-in in its presets; 250 Hz has no index on a Razer any more but its Hz.
#[test]
fn stand_ins_from_another_mouse_are_not_written() {
    let mut cur = st(2, 1, Some(50), false);
    cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
    {
        let s = cur.settings.as_mut().unwrap();
        (s.debounce_ms, s.scroll_reversed) = (6, true);
    }
    let put = |driver: &str, hz: Option<u16>, s: Settings| {
        let mut p = preset(driver, s);
        fit_to_mouse(driver, hz.map(exact), true, &cur, &mut p.settings, &mut p.buttons, &mut None).map(|_| p.settings)
    };
    let base = Settings { rate_idx: 0, debounce_ms: 0, scroll_reversed: false, ..cur.settings.clone().unwrap() };
    let got = put("razer", Some(250), base.clone()).unwrap();
    assert_eq!((got.rate_idx, got.debounce_ms, got.scroll_reversed), (2, 6, true));
    let got = put("noir-m1nex", None, Settings { debounce_ms: DEB_KEEP, ..base.clone() }).unwrap();
    assert_eq!((got.rate_idx, got.debounce_ms), (1, 6));
    // ICARUS has a scroll direction: that one is real
    assert!(!put("icarus-v2", None, Settings { debounce_ms: 8, ..base }).unwrap().scroll_reversed);
}

/// A mouse whose DPI may not be written (`dpi_readonly`, an ATK model with an unknown sensor) keeps its own DPI
/// and stage count; polling still comes from the preset.
#[test]
fn readonly_dpi_keeps_the_mouse_dpi() {
    let mut cur = st(2, 1, Some(50), false);
    cur.caps = Some(crate::driver::compx_brands::ATK_BASIC.clone());
    cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
    let have = cur.settings.clone().unwrap();
    let mut p = preset("atk-unknown", Settings { dpi_count: 1, dpi: crate::protocol::stages([12345]), ..have.clone() });
    fit_to_mouse("atk-unknown", None, true, &cur, &mut p.settings, &mut p.buttons, &mut None).unwrap();
    assert_eq!((p.settings.dpi, p.settings.dpi_count), (have.dpi, have.dpi_count));
    assert!(crate::driver::compx_brands::ATK_BASIC.onboard.dpi_readonly && !crate::driver::NO_ONBOARD.dpi_readonly);
}

/// A mouse that keeps polling, stages, buttons and lights in its profile (G PRO Wireless, G703): presets, undo and app
/// rules leave them as they are, and the battery saver has nothing to switch.
#[test]
fn what_a_profile_stores_is_not_taken_from_a_preset() {
    let caps = crate::driver::logitech::stored_caps().into_iter().find(|(n, _)| *n == "G703").unwrap().1;
    let mut cur = st(1, 4, Some(10), false);
    cur.caps = Some(caps.clone());
    cur.buttons = Some(crate::protocol::DEFAULT_BUTTONS);
    let have = cur.settings.clone().unwrap();
    let mut p = preset("logitech", Settings { rate_idx: 2, dpi: crate::protocol::stages([12000]), dpi_count: 1, ..have.clone() });
    let mut light = Some(Light::default());
    fit_to_mouse("logitech", None, true, &cur, &mut p.settings, &mut p.buttons, &mut light).unwrap();
    assert_eq!((p.settings.rate_idx, p.settings.dpi, p.settings.dpi_count), (have.rate_idx, have.dpi, have.dpi_count));
    assert_eq!((p.buttons, light), (crate::protocol::DEFAULT_BUTTONS, None));
    assert_eq!(saver_step(&cur, true, false, &mut None), None);
    // the same mouse without the rule does take the 500 Hz
    cur.caps.as_mut().unwrap().onboard.rate_on_save = false;
    assert!(saver_step(&cur, true, false, &mut None).is_some());
}

/// A setup from one PAW3955 Master on another: extras it has not (receiver light, angle on CID 2), did not read (long
/// range here) or does not take (sensor mode MAX) are left out, and the rest is applied. The window's own choices do
/// not come through here, so they are still refused by the driver.
#[test]
fn atk_3955_setup_from_another_model() {
    use crate::driver::{check_settings, compx_brands::{a9_air_plus_caps, caps_3955_of}};
    let mut cur = st(4, 2, Some(50), false);
    cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
    let put = |cur: &State, extras: &[(&str, u16)]| {
        let mut s = cur.settings.clone().unwrap();
        s.extras = extras.iter().map(|&(k, v)| (k.to_string(), v)).collect();
        s.dpi[0] = 1650;
        let (stored, mut b) = (s.clone(), cur.buttons.unwrap());
        fit_to_mouse("atk-3955", None, true, cur, &mut s, &mut b, &mut None).unwrap();
        assert_eq!(s.dpi[0], 1650, "the rest is still applied");
        let c = cur.caps.as_ref().unwrap();
        check_settings(c, c.dpi_max, &s, cur.settings.as_ref().unwrap()).unwrap();
        (s.extras, check_settings(c, c.dpi_max, &stored, cur.settings.as_ref().unwrap()))
    };
    let map = |e: &[(&str, u16)]| e.iter().map(|&(k, v)| (k.to_string(), v)).collect::<std::collections::BTreeMap<_, _>>();
    let saved = [("sensor_mode", 2), ("motion_sync", 1), ("ripple", 1), ("angle_tune", 5), ("bhop", 200), ("far_distance", 1), ("dongle_led", 1)];
    // CID 2 over the cable: no angle, bhop, light or MAX; its long range was not read
    cur.caps = Some(caps_3955_of(2, 129, false).clone());
    cur.settings.as_mut().unwrap().extras = map(&[("sensor_mode", 1), ("motion_sync", 0), ("ripple", 0)]);
    let (extras, direct) = put(&cur, &saved);
    assert_eq!(extras, map(&[("sensor_mode", 1), ("motion_sync", 1), ("ripple", 1)]));
    assert!(direct.is_err(), "the same, chosen in the window");
    // the A9 Air + has them all, but its angle was not read
    cur.caps = Some(a9_air_plus_caps().clone());
    cur.settings.as_mut().unwrap().extras =
        map(&[("sensor_mode", 0), ("motion_sync", 0), ("ripple", 0), ("bhop", 0), ("far_distance", 0), ("dongle_led", 0)]);
    let want: Vec<_> = saved.into_iter().filter(|(k, _)| *k != "angle_tune").collect();
    assert_eq!(put(&cur, &saved).0, map(&want));
}

/// A Logitech preset from before 16/12 knows no scroll direction: the mouse keeps its own; a newer one sets it.
#[test]
fn old_logitech_preset_keeps_the_scroll_direction() {
    let mut cur = st(2, 1, Some(50), false);
    cur.caps = Some(crate::driver::logitech::CAPS.clone());
    cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
    cur.settings.as_mut().unwrap().scroll_reversed = true;
    let put = |own: bool| {
        let mut p = preset("logitech", Settings { scroll_reversed: false, ..cur.settings.clone().unwrap() });
        fit_to_mouse("logitech", None, own, &cur, &mut p.settings, &mut p.buttons, &mut None).unwrap();
        p.settings.scroll_reversed
    };
    assert!(put(false));
    assert!(!put(true));
}

/// A preset of a mouse with one DPI does not take away the stages of a mouse that can have fewer.
#[test]
fn one_dpi_preset_keeps_the_stages() {
    let mut cur = st(3, 4, Some(50), false);
    cur.buttons = Some([[0x20, 9, 0, 0]; 8]);
    let mut razer = crate::driver::caps_of("razer").unwrap().clone();
    cur.caps = Some(razer.clone());
    let has = cur.settings.clone().unwrap();
    let one = Settings { dpi_count: 1, active_stage: 1, dpi: crate::protocol::stages([1250]), ..has.clone() };
    let put = |driver: &str, cur: &State, mut b: [Button; 8]| {
        let mut s = one.clone();
        fit_to_mouse(driver, None, true, cur, &mut s, &mut b, &mut None).map(|_| s)
    };
    for (driver, b) in [("razer", [crate::driver::UNKNOWN_BUTTON; 8]), ("logitech", crate::protocol::DEFAULT_BUTTONS)] {
        let s = put(driver, &cur, b).unwrap();
        assert_eq!((s.dpi_count, s.active_stage, s.dpi[2], s.dpi[0]), (has.dpi_count, 3, 1250, has.dpi[0]), "{driver}");
    }
    // saved by the user with one stage since: that is what they get
    assert_eq!(put("razer", &cur, crate::protocol::DEFAULT_BUTTONS).unwrap().dpi_count, 1);
    // a mouse with a fixed number of stages still refuses it
    razer.onboard.stages_editable = false;
    cur.caps = Some(razer);
    assert!(put("logitech", &cur, crate::protocol::DEFAULT_BUTTONS).is_err());
}

/// The saver lowered 1000 Hz when that was number 4 in the list; it puts back 1000 Hz, not number 4.
#[test]
fn saver_puts_back_1000_hz_after_a_list_change() {
    let mut s = st(1, 2, Some(80), true);
    let razer = crate::driver::all().iter().map(|d| d.caps()).find(|c| c.id == "razer").unwrap();
    s.caps = Some(razer.clone());
    assert_eq!(s.rate_hz(), Some(500));
    let mut restore = Some(4);
    assert_eq!(saver_step(&s, true, false, &mut restore), Some(3));
    assert_eq!(restore, None);
}

#[test]
fn single_dpi_mouse_takes_the_active_stage() {
    let mut cur = st(1, 4, Some(50), false);
    {
        let s = cur.settings.as_mut().unwrap();
        s.dpi_count = 1;
        s.dpi = crate::protocol::stages([800, 0, 0, 0, 0, 0]);
    }
    let p = preset("spirit", st(3, 4, None, false).settings.unwrap()); // stage 3 = 1600 DPI
    assert_eq!(fit_issue(&p.settings, &p.driver, &cur), None);
    let (s, _) = merge(&p, cur.settings.as_ref().unwrap(), &[[0x20, 1, 0, 0]; 8], &crate::protocol::REMAPPABLE, false);
    assert_eq!((s.dpi_count, s.active_stage, s.dpi[0]), (1, 1, 1600));
    // stage unknown in the preset: the mouse keeps its DPI
    let mut p0 = p.clone();
    p0.settings.active_stage = 0;
    assert_eq!(merge(&p0, cur.settings.as_ref().unwrap(), &[[0x20, 1, 0, 0]; 8], &crate::protocol::REMAPPABLE, false).0.dpi[0], 800);
}

/// A mouse whose number of DPI stages can be set takes a preset with another number, up to its limit.
#[test]
fn preset_with_other_stage_count() {
    let mut cur = st(1, 4, None, false);
    cur.settings.as_mut().unwrap().dpi_count = 1;
    let p = preset("spirit", st(3, 4, None, false).settings.unwrap());
    let (cs, cb) = (cur.settings.clone().unwrap(), [[0x20, 1, 0, 0]; 8]);
    assert_eq!(merge(&p, &cs, &cb, &[], false).0.dpi_count, 1);
    let mut c = crate::driver::spirit::CAPS.clone();
    c.onboard.stages_editable = true;
    cur.caps = Some(c.clone());
    assert_eq!(fit_issue(&p.settings, "spirit", &cur), None);
    let s = merge(&p, &cs, &cb, &[], true).0;
    assert_eq!((s.dpi_count, s.active_stage, s.dpi), (p.settings.dpi_count, 3, p.settings.dpi));
    assert!(crate::driver::check_settings(&c, 16000, &s, &cs).is_ok());
    let seven = Settings { dpi_count: 7, ..p.settings.clone() };
    assert!(crate::driver::check_settings(&c, 16000, &seven, &cs).unwrap_err().contains("1..6"));
    c.onboard.stages_editable = false;
    assert!(crate::driver::check_settings(&c, 16000, &s, &cs).is_err());
}

/// Stored before Wispmouse read this mouse's buttons: each stays as the mouse has it.
#[test]
fn old_onboard_setup_keeps_the_mouses_buttons() {
    let mut cur = st(1, 3, None, false);
    cur.caps = Some(crate::driver::compx::CAPS_SPIRIT_PRO.clone());
    let mine = [[0x10, 1, 6, 0]; 8];
    cur.buttons = Some(mine);
    let mut s = cur.settings.clone().unwrap();
    let mut b = crate::driver::loaded_buttons("spirit-pro", false, crate::protocol::DEFAULT_BUTTONS);
    fit_to_mouse("spirit-pro", None, true, &cur, &mut s, &mut b, &mut None).unwrap();
    assert_eq!(b, mine);
    let mut light = Some(Light::default());
    let mut b = crate::protocol::DEFAULT_BUTTONS;
    fit_to_mouse("spirit-pro", None, true, &cur, &mut s, &mut b, &mut light).unwrap();
    assert_eq!((b, light.is_some()), (crate::protocol::DEFAULT_BUTTONS, true));
    fit_to_mouse("iris", None, true, &cur, &mut s, &mut b, &mut light).unwrap();
    assert_eq!((b, light), (mine, None), "another model: neither buttons nor light");
}
