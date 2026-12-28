use super::*;

fn hex(s: &str) -> Vec<u8> {
    s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
}
fn hexf(s: &str) -> Frame {
    let mut v = hex(s);
    v.resize(64, 0);
    v.try_into().unwrap()
}

// Real replies from the user's mouse (docs/backup/20261214-140724-dongle.json).
const FW: &str = "aa 03 00 24 38 00 00 00 59 4a 58 2e 63 6f 2e 6d 6f 75 73 65 32 37 33 32 32 37 4a 75 6e 20 32 32 20 32 30 32 36 31 30 3a 31 30 3a 31 34 41 70 72 20 20 37 20 32 30 32 36 31 34 3a 33 36 3a 31 36";
const BAT: &str = "aa 30 a5 2e 0a 00 00 00 2c 00";
const SET: &str = "aa 0e a5 3c 2e 00 00 00 00 06 04 06 03 90 01 20 03 40 06 80 0c 00 19 e0 2e 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 30 08 14 01";
const BTN: &str = "aa 08 a5 07 20 00 00 00 20 01 00 00 20 02 00 00 20 04 00 00 20 08 00 00 20 10 00 00 21 55 00 00 21 38 01 00 21 38 ff 00";

/// A slider value below 0 is a plain negative number for the window and in files, i16 bits for the drivers.
#[test]
fn negative_extras_round_trip() {
    let mut s = DEFAULT_SETTINGS;
    s.extras.insert("angle_tune".into(), -30i16 as u16);
    s.extras.insert("sleep".into(), 65535);
    let j = serde_json::to_value(&s).unwrap();
    assert_eq!((&j["extras"]["angle_tune"], &j["extras"]["sleep"]), (&serde_json::json!(-30), &serde_json::json!(65535)));
    assert_eq!(serde_json::from_value::<Settings>(j).unwrap(), s);
    let x = crate::driver::Extra { key: "angle_tune", label: "x", options: &[] };
    assert!(x.accepts(-30i16 as u16) && x.accepts(0) && x.accepts(30) && !x.accepts(31) && !x.accepts(-31i16 as u16));
    let j = serde_json::to_value(&x).unwrap();
    assert_eq!(j["kind"], serde_json::json!({ "type": "slider", "min": -30, "max": 30, "step": 1, "unit": "°" }));
}

/// Presets and history from before there were 8 stages hold 6 values; more than 8 is an error, not a cut.
#[test]
fn reads_settings_with_six_or_eight_stages() {
    let json = |dpi: &str| format!(r#"{{"rate_idx":4,"dpi_count":6,"active_stage":3,"dpi":{dpi},"scroll_reversed":false,"debounce_ms":8}}"#);
    let read = |dpi: &str| serde_json::from_str::<Settings>(&json(dpi));
    assert_eq!(read("[400,800,1600,3200,6400,12000]").unwrap().dpi, [400, 800, 1600, 3200, 6400, 12000, 0, 0]);
    let s = read("[1,2,3,4,5,6,7,8]").unwrap();
    assert_eq!(s.dpi, [1, 2, 3, 4, 5, 6, 7, 8]);
    assert_eq!(serde_json::from_str::<Settings>(&serde_json::to_string(&s).unwrap()).unwrap(), s);
    assert!(read("[1,2,3,4,5,6,7,8,9]").is_err());
}

#[test]
fn read_requests_match_frames_sent_to_device() {
    assert_eq!(req_firmware(), hexf("55 03 00 00"));
    assert_eq!(req_battery(), hexf("55 30 a5 2e 2e"));
    assert_eq!(req_settings(), hexf("55 0e a5 2e 2e"));
    assert_eq!(req_buttons(1), hexf("55 08 a5 20 20"));
    assert_eq!(req_buttons(5), hexf("55 08 a5 24 20 00 00 04"));
}

#[test]
fn decodes_real_replies() {
    let fw = parse_firmware(&hexf(FW));
    assert_eq!((fw.name.as_str(), fw.mouse.as_str(), fw.receiver.as_str()), ("YJX.co.mouse", "227", "273"));
    assert_eq!((fw.model.as_str(), fw.max_dpi), ("Spirit 3315", 16000));
    assert!(fw.known());
    // the dongle answering while the mouse is off: no mouse version -> plain name, safe DPI cap, asked again later
    let mut off = hexf(FW);
    off[4 + 19..4 + 22].fill(0);
    let fw = parse_firmware(&off);
    assert_eq!((fw.model.as_str(), fw.max_dpi, fw.known()), ("Spirit", 12000, false));
    assert_eq!(parse_battery(&hexf(BAT)), Battery { percent: Some(44), charging: false, ..Battery::now() });
    // what the window gets
    assert_eq!(serde_json::to_string(&parse_battery(&hexf(BAT))).unwrap(), r#"{"percent":44,"charging":false,"stale":false}"#);
    let (_, s) = parse_settings(&hexf(SET)).unwrap();
    assert_eq!(
        s,
        Settings { rate_idx: 4, dpi_count: 6, active_stage: 3, dpi: stages([400, 800, 1600, 3200, 6400, 12000]),
                   scroll_reversed: false, debounce_ms: 8, extras: BTreeMap::new() }
    );
    assert_eq!(parse_buttons(1, &hexf(BTN)).unwrap(), DEFAULT_BUTTONS);
    // the factory values we reset to are exactly what the factory-fresh mouse reported
    assert_eq!(parse_settings(&hexf(SET)).unwrap().1, DEFAULT_SETTINGS);
}

#[test]
fn write_frames_match_frames_proven_on_device() {
    let (mut block, mut s) = parse_settings(&hexf(SET)).unwrap();
    s.dpi[0] = 500;
    block.apply(&s);
    assert_eq!(
        req_write_settings(&block),
        hexf("55 0f ae a0 2e 00 00 00 00 06 04 06 03 f4 01 20 03 40 06 80 0c 00 19 e0 2e 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 30 08 14 01")
    );
    assert_eq!(req_rate(3), hexf("55 23 ae 06 03 00 00 00 00 00 03"));
    assert_eq!(req_rate(4), hexf("55 23 ae 07 03 00 00 00 00 00 04"));
    assert_eq!(req_dpi_live(2, 800), hexf("55 22 ae 28 03 00 00 00 00 00 02 20 03"));
    assert_eq!(req_dpi_live(3, 1600), hexf("55 22 ae 4c 03 00 00 00 00 00 03 40 06"));
    assert_eq!(
        req_write_buttons(1, &DEFAULT_BUTTONS),
        hexf("55 09 a5 07 20 00 00 00 20 01 00 00 20 02 00 00 20 04 00 00 20 08 00 00 20 10 00 00 21 55 00 00 21 38 01 00 21 38 ff 00")
    );
}

/// Frames and replies of the profile test on the user's 3315 (2026-12-16, every byte restored afterwards).
#[test]
fn profiles_match_device() {
    let rest = "06 04 06 03 90 01 20 03 40 06 80 0c 00 19 e0 2e 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 01 30 08 14 01";
    let (mut b, s) = parse_settings(&hexf(SET)).unwrap();
    assert_eq!(b.profile(), Some(1));
    b.set_profile(2);
    assert_eq!(req_write_settings(&b), hexf(&format!("55 0f ae 3e 2e 00 00 01 01 {rest}")));
    // asked for index 0 while profile 2 is active: byte 4 says which, the settings are the shared ones
    let (b, s2) = parse_settings(&hexf(&format!("aa 0e a5 3d 2e 00 00 00 01 {rest}"))).unwrap();
    assert_eq!((b.profile(), s2), (Some(2), s));
    let mut t = DEFAULT_BUTTONS;
    t[3] = [0x20, 0x10, 0, 0];
    let f = req_write_buttons(2, &t);
    assert_eq!(f[..32], hexf("55 09 a5 10 20 00 00 01 20 01 00 00 20 02 00 00 20 04 00 00 20 10 00 00 20 10 00 00 21 55 00 00")[..32]);
    let mut r = f;
    (r[0], r[1]) = (0xAA, CMD_RD_BTN);
    assert_eq!(parse_buttons(2, &r).unwrap(), t);
    assert!(parse_buttons(1, &r).is_err());
}

/// The wheel takes what the Hub offers for it; left and the DPI button stay.
#[test]
fn wheel_and_polling_actions() {
    let ok = |i: usize, b: Button| {
        let mut t = DEFAULT_BUTTONS;
        t[i] = b;
        validate_buttons(&t, &DEFAULT_BUTTONS).is_ok()
    };
    assert!(ok(6, [0x30, 0xE9, 0, 0]) && ok(7, [0x21, 0x38, 1, 0]) && ok(1, [0x21, 0x38, 0xFF, 0]));
    assert!(!ok(6, [0, 0, 0, 0]) && !ok(7, [0xF0, 1, 1, 0]) && !ok(6, [0x21, 0x55, 0, 0]));
    assert!(ok(3, [0xF0, 2, 1, 0]) && ok(3, [0xF0, 2, 3, 0]) && !ok(3, [0xF0, 2, 4, 0]) && !ok(3, [0xF0, 3, 1, 0]));
    assert!(!ok(0, [0x20, 2, 0, 0]) && !ok(5, [0xF0, 1, 1, 0]));
}

#[test]
fn unknown_bytes_survive_apply() {
    let (mut block, s) = parse_settings(&hexf(SET)).unwrap();
    let before = block.clone();
    block.apply(&s);
    assert_eq!(block, before);
}

#[test]
fn whitelist_blocks_everything_else() {
    assert!(allowed(&req_settings()) && allowed(&req_rate(4)) && allowed(&req_write_buttons(5, &DEFAULT_BUTTONS)) && !allowed(&req_write_buttons(6, &DEFAULT_BUTTONS)));
    assert!(!allowed(&frame(0x0D, PLAIN, &[1])));          // macro chunk not in Hub shape (d[3] != 0)
    assert!(!allowed(&frame(0x10, READ, &[])));            // commit without the 0x22 marker
    assert!(!allowed(&frame(0x21, READ, &[3])));           // lighting
    assert!(!allowed(&frame(CMD_WR_SET, READ, &[0x2E]))); // wrong type
    // a chunk running past the 4224-byte pool, or with junk after its data, is refused
    let mut f = frame(CMD_MACRO_WR, PLAIN, &[56, 0x60, 0x10, 0]);
    f[3] = 0;
    assert!(!allowed(&f));
    let mut f = frame(CMD_MACRO_WR, PLAIN, &[1, 0, 0, 0, 0x40, 0x99]);
    f[3] = 0;
    assert!(!allowed(&f));
}

#[test]
fn macro_pool_matches_hub_encoding() {
    // slot 10 = autoclicker: left press (delay 10), left release (delay 10, last); slots 1..9 empty
    let mut slots = vec![Vec::new(); 9];
    slots.push(autoclick_macro(1, 20));
    let (pool, used) = build_macro_pool(&slots).unwrap();
    assert_eq!(used, 64 + 9 * 4 + 2 * 4);
    // offset table: slot i starts at 64 + 4i for the empty ones, slot 10 at 100
    assert_eq!(&pool[0..4], &[64, 0, 68, 0]);
    assert_eq!(&pool[18..20], &[100, 0]);
    assert_eq!(&pool[64..68], &[0, 0, 0x80, 0]); // empty marker
    assert_eq!(&pool[100..108], &[10, 0, 0x43, 1, 10, 0, 0x83, 1]); // MOUSE|down, MOUSE|last

    let frames = req_macro_upload(&pool, used);
    assert_eq!(frames.len(), 3); // 108 bytes = 56 + 52, then commit
    assert_eq!(&frames[0][..8], &[0x55, 0x0D, 0x00, 0x00, 56, 0, 0, 0]);
    assert_eq!(&frames[1][..8], &[0x55, 0x0D, 0x00, 0x00, 52, 56, 0, 0]);
    assert_eq!(&frames[2][..5], &[0x55, 0x10, 0xA5, 0x22, 0]);
    assert!(frames.iter().all(allowed));

    // keyboard: modifier vs normal key
    let k = |code| MacroEvent { kind: MacroKind::Key, code, down: true, delay: 0 };
    assert_eq!(event_type(&k(225)), 0x41);
    assert_eq!(event_type(&k(4)), 0x42);
    // the wait is u16 LE; none before another event becomes 2 ms, none at the end stays
    let slow = MacroEvent { delay: 300, ..k(4) };
    let (pool, _) = build_macro_pool(&[vec![slow, k(4), MacroEvent { down: false, ..k(4) }]]).unwrap();
    assert_eq!(&pool[64..76], &[0x2C, 1, 0x42, 4, 2, 0, 0x42, 4, 0, 0, 0x82, 4]);
    assert!(build_macro_pool(&[vec![MacroEvent { delay: MACRO_DELAY_MAX + 1, ..slow }]]).is_err());
    assert!(build_macro_pool(&[vec![k(4); 201]]).is_err());
}

/// A frame without an answer goes out again; an upload that did not arrive is an error, unless the mouse never answers.
#[test]
fn macro_frames_go_out_again() {
    let (pool, used) = build_macro_pool(&[autoclick_macro(1, 20)]).unwrap();
    let frames = req_macro_upload(&pool, used);
    let echo = |f: &Frame| { let mut r = *f; (r[0], r[3]) = (0xAA, 0x77); r };
    // the mouse's answers: a whole copy; one with a hole is not an answer
    assert!(frames.iter().all(|f| macro_answered(f, &echo(f))));
    let mut torn = echo(&frames[0]);
    torn[10] ^= 1;
    assert!(!macro_answered(&frames[0], &torn) && !macro_answered(&frames[1], &echo(&frames[0])) && !macro_answered(&frames[0], &[]));

    // which sends get no answer -> (result, what was sent)
    let run = |proven: bool, lost: &dyn Fn(usize) -> bool| {
        let mut sent = Vec::new();
        let r = send_macro(&frames, proven, |f, _| {
            sent.push(frames.iter().position(|x| x == f).unwrap());
            Ok(!lost(sent.len() - 1))
        });
        (r.is_ok(), sent)
    };
    let all: Vec<usize> = (0..frames.len()).collect();
    assert_eq!(all.len(), 3);
    assert_eq!(run(true, &|_| false), (true, all.clone()));
    assert_eq!(run(true, &|n| n == 1), (true, vec![0, 1, 1, 2]), "one lost on the way");
    assert_eq!(run(true, &|n| n >= 1), (false, vec![0, 1, 1, 1]), "gone half way");
    assert_eq!(run(true, &|_| true), (false, vec![0, 0, 0]), "asleep");
    assert_eq!(run(false, &|n| n >= 1), (false, vec![0, 1, 1, 1]), "it does answer, and went away");
    assert_eq!(run(false, &|_| true), (true, vec![0, 0, 0, 1, 2]), "never answers: as before");
    // a broken connection stops at once
    assert_eq!(send_macro(&frames, true, |_, _| Err("putus".into())), Err("putus".into()));
}

#[test]
fn macro_events_from_editor() {
    let e: MacroEvent = serde_json::from_str(r#"{"kind":"key","code":4,"down":true,"delay":10}"#).unwrap();
    assert_eq!(e, MacroEvent { kind: MacroKind::Key, code: 4, down: true, delay: 10 });
    assert!(macro_event_ok(&e));
    assert!(!macro_event_ok(&MacroEvent { code: 0, ..e }));
    assert!(!macro_event_ok(&MacroEvent { code: 232, ..e }));
    let m = MacroEvent { kind: MacroKind::Mouse, code: 16, down: false, delay: 0 };
    assert!(macro_event_ok(&m));
    assert!(!macro_event_ok(&MacroEvent { code: 3, ..m }));
    // Ctrl down + A down/up + Ctrl up in slot 1, as the Hub encodes them
    let ctrl = MacroEvent { kind: MacroKind::Key, code: 224, down: true, delay: 5 };
    let slot = vec![ctrl, e, MacroEvent { down: false, ..e }, MacroEvent { down: false, ..ctrl }];
    let (pool, _) = build_macro_pool(&[slot]).unwrap();
    assert_eq!(&pool[64..80], &[5, 0, 0x41, 224, 10, 0, 0x42, 4, 10, 0, 0x02, 4, 5, 0, 0x81, 224]);
}

#[test]
fn macro_bindings() {
    assert_eq!(macro_binding(9, MACRO_MODE_HOLD, 5), [0x70, 9, 1, 2]);
    assert_eq!(macro_binding(0, MACRO_MODE_COUNT, 3), [0x70, 0, 3, 0]);
    assert!(action_allowed(&macro_binding(9, MACRO_MODE_TOGGLE, 1)));
    assert!(!action_allowed(&[0x70, 10, 1, 2])); // slot out of range
    assert!(!action_allowed(&[0x70, 0, 2, 2]));  // hold with a count
    assert!(!action_allowed(&[0x70, 0, 1, 1]));  // unknown mode
    assert_eq!(autoclick_macro(1, 0)[0].delay, 0); // "as fast as possible"
    assert_eq!(autoclick_macro(1, 999)[1].delay, 255); // capped at 510 ms per click
}

#[test]
fn validation() {
    let (_, cur) = parse_settings(&hexf(SET)).unwrap();
    let mut s = cur.clone();
    assert!(validate_settings(&s, &cur, 16000).is_ok());
    s.dpi[5] = 16100;
    assert!(validate_settings(&s, &cur, 16000).is_err());
    s.dpi[5] = 12050;
    assert!(validate_settings(&s, &cur, 16000).is_err());
    let mut s = cur.clone();
    s.active_stage = 7;
    assert!(validate_settings(&s, &cur, 16000).is_err());
    let mut b = DEFAULT_BUTTONS;
    b[3] = [0x20, 0x10, 0, 0];
    assert!(validate_buttons(&b, &DEFAULT_BUTTONS).is_ok());
    b[0] = [0x20, 0x02, 0, 0];
    assert!(validate_buttons(&b, &DEFAULT_BUTTONS).is_err());
    let mut b = DEFAULT_BUTTONS;
    b[2] = [0x70, 12, 1, 0]; // macro binding to a slot that does not exist
    assert!(validate_buttons(&b, &DEFAULT_BUTTONS).is_err());
}

/// Replies captured through the dongle while the cable was also plugged in (2026-12-14).
#[test]
fn rejects_receiver_placeholder_replies() {
    let set = "aa 0e a5 2f 2e 00 00 00 00 06 04 06 03 ff ff ff ff ff ff ff ff ff ff ff ff 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 ff ff ff ff";
    assert!(parse_settings(&hexf(set)).is_err());
    let btn = "aa 08 a5 00 20 00 00 00 ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff ff";
    assert!(parse_buttons(1, &hexf(btn)).is_err());
}

#[test]
fn notify() {
    assert_eq!(parse_notify(&hexf("aa fa 00 00 00 00 00 00 10 02")), Some(Notify::DpiStage(2)));
    assert_eq!(parse_notify(&hexf("aa fa 00 00 00 00 00 00 11 02")), None);
    // captured from the user's mouse via the dongle: put on the dock, then taken off
    assert_eq!(parse_notify(&hexf("aa fa a5 58 38 00 00 00 d0 4f 01")), Some(Notify::Battery { percent: 79, charging: true }));
    assert_eq!(parse_notify(&hexf("aa fa a5 5d 38 00 00 00 d0 55 00")), Some(Notify::Battery { percent: 85, charging: false }));
}
