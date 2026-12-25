use super::*;

/// In-memory stand-in for HKCU\Control Panel\Cursors.
#[derive(Default)]
struct MemReg(BTreeMap<String, RegVal>);
impl Reg for MemReg {
    fn set(&mut self, name: &str, val: &RegVal) -> Result<(), String> {
        self.0.insert(name.into(), val.clone());
        Ok(())
    }
    fn get_str(&self, name: &str) -> Option<String> {
        match self.0.get(name)? {
            RegVal::Sz(s) | RegVal::Expand(s) => Some(s.clone()),
            RegVal::Dword(_) => None,
        }
    }
    fn get_dword(&self, name: &str) -> Option<u32> {
        match self.0.get(name)? {
            RegVal::Dword(v) => Some(*v),
            _ => None,
        }
    }
}

fn solid(w: u32, h: u32) -> Rgba {
    Rgba { w, h, px: [10u8, 20, 30, 255].repeat((w * h) as usize) }
}

#[test]
fn src_names_only_rusts_own() {
    assert!(valid_src_name("src-abc123.cur"));
    assert!(valid_src_name("src-z.png"));
    assert!(valid_src_name("src-0a.ani"));
    for bad in [
        "",
        "abc.cur",
        "src-.cur",
        "src-abc.exe",
        "src-ABC.cur",
        "src-a/b.cur",
        "src-a\\b.cur",
        "src-..cur",
        "../src-a.cur",
        "src-a.cur/..",
        "C:\\x\\src-a.cur",
        "src-a.b.cur",
        "src-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa.cur",
    ] {
        assert!(!valid_src_name(bad), "{bad}");
    }
}

#[test]
fn builtin_files_and_ids() {
    assert_eq!(parse_builtin_file("bi-wisp-green-Arrow.cur"), Some((0, Role::Arrow)));
    assert_eq!(parse_builtin_file("bi-neon-pink-SizeNESW.cur"), Some((3, Role::SizeNESW)));
    assert_eq!(parse_builtin_file("bi-nope-Arrow.cur"), None);
    assert_eq!(parse_builtin_file("bi-snow-Help.cur"), None);
    assert_eq!(parse_builtin_file("bi-snow-Arrow.png"), None);
    assert!(is_builtin_id("ink") && !is_builtin_id("set-ink"));
    assert!(valid_set_id("set-mj3k9x2a") && !valid_set_id("set-") && !valid_set_id("set-A1") && !valid_set_id("ink"));
    assert!(!valid_set_id("set-../../x") && !valid_set_id(&format!("set-{}", "a".repeat(25))));
}

#[test]
fn names_are_cleaned() {
    assert_eq!(clean_name("  Biru\u{7}\n kesayangan "), Some("Biru kesayangan".into()));
    assert_eq!(clean_name(" \t "), None);
    assert_eq!(clean_name(&"x".repeat(80)).unwrap().chars().count(), MAX_NAME);
}

#[test]
fn hotspot_is_clamped() {
    assert_eq!(clamp_hotspot([5.0, 3.0], 32, 32), [5, 3]);
    assert_eq!(clamp_hotspot([40.0, 99.0], 32, 16), [31, 15]);
    assert_eq!(clamp_hotspot([-4.0, f64::NAN], 32, 32), [0, 0]);
    assert_eq!(clamp_hotspot([f64::INFINITY, 2.6], 32, 32), [0, 3]);
    assert_eq!(clamp_hotspot([1e30, 1.0], 1, 1), [0, 0]);
}

#[test]
fn hotspot_scales_per_entry() {
    assert_eq!(scale_hot(5, 32, 32), 5);
    assert_eq!(scale_hot(5, 32, 64), 10);
    assert_eq!(scale_hot(13, 32, 128), 52);
    assert_eq!(scale_hot(31, 32, 128), 124);
    assert_eq!(scale_hot(0, 32, 128), 0);
    assert_eq!(scale_hot(127, 128, 32), 31);
    assert_eq!(scale_hot(5, 32, 48), 8);
}

#[test]
fn built_cur_has_every_size_and_scaled_hotspot() {
    let cur = multi_size_cur(&solid(32, 32), [5, 3]);
    let e = parse_icondir(&cur, false).expect("valid .cur");
    assert_eq!(e.iter().map(|x| x.w).collect::<Vec<_>>(), SIZES.to_vec());
    assert_eq!(e[0].hot, [5, 3]);
    assert_eq!(e[2].hot, [scale_hot(5, 32, 64), scale_hot(3, 32, 64)]);
    assert_eq!(inspect(Kind::Cur, &cur).unwrap(), (128, 128, [e[4].hot[0], e[4].hot[1]]));
}

#[test]
fn non_square_png_is_padded_and_hotspot_kept() {
    let tall = solid(16, 32);
    let png = encode_png(&tall);
    assert_eq!(decode_png(&png).unwrap(), tall);
    let cur = multi_size_cur(&tall, [15, 31]);
    let e = parse_icondir(&cur, false).unwrap();
    assert_eq!(e[0].hot, [15, 31]);
    assert_eq!(e[4].hot, [60, 124]);
}

#[test]
fn png_too_big_or_broken_is_refused() {
    assert!(decode_png(&encode_png(&solid(257, 4))).unwrap_err().contains("terlalu besar"));
    assert!(decode_png(b"not a png at all, sorry").is_err());
    assert!(inspect(Kind::Cur, b"\x00\x00\x01\x00\x01\x00").is_err());
    assert!(inspect(Kind::Ani, b"RIFF\x04\x00\x00\x00ACON").is_err());
}

#[test]
fn cur_hotspot_patch_keeps_pictures() {
    let cur = multi_size_cur(&solid(32, 32), [0, 0]);
    let patched = patch_cur_hotspot(&cur, [64, 200]).unwrap();
    let e = parse_icondir(&patched, false).unwrap();
    assert_eq!(e[4].hot, [64, 127]); // clamped to the largest entry, then scaled
    assert_eq!(e[0].hot, [scale_hot(64, 128, 32), 31]);
    let header = 6 + 16 * SIZES.len();
    assert_eq!(cur[header..], patched[header..]);
}

#[test]
fn ani_first_frame_is_read() {
    let frame = multi_size_cur(&solid(32, 32), [7, 9]);
    let mut fram = b"fram".to_vec();
    fram.extend_from_slice(b"icon");
    fram.extend_from_slice(&(frame.len() as u32).to_le_bytes());
    fram.extend_from_slice(&frame);
    let mut body = b"ACON".to_vec();
    body.extend_from_slice(b"anih");
    body.extend_from_slice(&36u32.to_le_bytes());
    body.extend_from_slice(&[0u8; 36]);
    body.extend_from_slice(b"LIST");
    body.extend_from_slice(&(fram.len() as u32).to_le_bytes());
    body.extend_from_slice(&fram);
    let mut ani = b"RIFF".to_vec();
    ani.extend_from_slice(&(body.len() as u32).to_le_bytes());
    ani.extend_from_slice(&body);
    let (w, h, hot) = inspect(Kind::Ani, &ani).unwrap();
    assert_eq!((w, h), (128, 128));
    assert_eq!(hot, [scale_hot(7, 32, 128), scale_hot(9, 32, 128)]);
}

#[test]
fn recolor_uses_fill_and_outline() {
    let shape = Rgba { w: 3, h: 1, px: vec![255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 0, 0] };
    let out = recolor(&shape, [1, 2, 3], [9, 8, 7]);
    assert_eq!(out.px, vec![1, 2, 3, 255, 9, 8, 7, 255, 0, 0, 0, 0]);
}

#[test]
fn builtin_shapes_decode_and_recolor() {
    for r in ROLES {
        let img = builtin_rgba(1, r);
        assert_eq!((img.w, img.h), (128, 128));
        assert!(img.px.chunks_exact(4).any(|p| p[3] == 255), "{r:?} has no solid pixels");
    }
    assert_eq!(builtin_sets().len(), THEMES.len());
    assert!(builtin_sets().iter().all(|s| s.builtin && s.roles.len() == 12));
}

#[test]
fn downscale_keeps_coverage() {
    let half = Rgba { w: 4, h: 4, px: (0..16).flat_map(|i| if i % 4 < 2 { [200, 0, 0, 255] } else { [0, 0, 0, 0] }).collect() };
    let small = resize(&half, 2);
    assert_eq!(&small.px[0..4], &[200, 0, 0, 255]);
    assert_eq!(small.px[7], 0);
    let one = resize(&half, 1);
    assert_eq!(one.px, vec![200, 0, 0, 128]);
}

#[test]
fn registry_for_apply_writes_every_role() {
    let mut paths = BTreeMap::new();
    paths.insert(Role::Arrow, "C:\\w\\applied-x-Arrow.cur".to_string());
    paths.insert(Role::Wait, "C:\\w\\applied-x-Wait.ani".to_string());
    let mut reg = MemReg::default();
    write_values(&mut reg, &apply_values(&paths, 64)).unwrap();
    assert_eq!(reg.get_str("Arrow").as_deref(), Some("C:\\w\\applied-x-Arrow.cur"));
    assert_eq!(reg.get_str("Wait").as_deref(), Some("C:\\w\\applied-x-Wait.ani"));
    // a role the set leaves empty gets the Aero value, and extra roles are reset too
    assert_eq!(reg.get_str("Hand").as_deref(), Some("%SystemRoot%\\cursors\\aero_link.cur"));
    assert_eq!(reg.get_str("Help").as_deref(), Some("%SystemRoot%\\cursors\\aero_helpsel.cur"));
    assert_eq!(reg.get_str("Pin").as_deref(), Some("%SystemRoot%\\cursors\\aero_pin.cur"));
    assert_eq!(reg.get_str("IBeam").as_deref(), Some(""));
    assert_eq!(reg.get_dword("Scheme Source"), Some(0));
    assert_eq!(reg.get_dword("CursorBaseSize"), Some(64));
    assert_eq!(reg.0.get(""), Some(&RegVal::Sz(String::new())));
    assert!(matches!(reg.0.get("Arrow"), Some(RegVal::Expand(_))));
    assert_eq!(reg.0.len(), 17 + 3);
    assert!(!reg.0.contains_key("Custom Cursor"));
}

#[test]
fn registry_for_default_is_the_aero_scheme() {
    let mut reg = MemReg::default();
    // a previous set left its own files everywhere
    for (n, _, _) in SCHEME {
        reg.set(n, &RegVal::Expand(format!("C:\\old\\{n}.cur"))).unwrap();
    }
    write_values(&mut reg, &default_values(48)).unwrap();
    for (n, aero, _) in SCHEME {
        assert_eq!(reg.get_str(n).as_deref(), Some(aero), "{n}");
    }
    assert_eq!(reg.get_str("Arrow").as_deref(), Some("%SystemRoot%\\cursors\\aero_arrow.cur"));
    assert_eq!(reg.get_str("Crosshair").as_deref(), Some(""));
    assert_eq!(reg.get_dword("Scheme Source"), Some(2));
    assert_eq!(reg.get_str("").as_deref(), Some("Windows Aero"));
    assert_eq!(reg.get_dword("CursorBaseSize"), Some(48));
}

#[test]
fn system_root_is_expanded() {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    assert_eq!(expand("%SystemRoot%\\cursors\\aero_arrow.cur"), format!("{root}\\cursors\\aero_arrow.cur"));
    assert_eq!(expand("C:\\x\\a.cur"), "C:\\x\\a.cur");
}

#[test]
fn save_shape_matches_the_window() {
    // what pages/cursor.ts sends: the full CursorImg with preview and extra fields
    let json = r#"{"id":"set-abc","name":"Biru","roles":{"Arrow":{"file":"src-a1.png","kind":"png","hotspot":[3,4],"w":32,"h":32,"preview":"data:x"}}}"#;
    let s: SetIn = serde_json::from_str(json).unwrap();
    assert_eq!(s.roles[&Role::Arrow].file, "src-a1.png");
    assert!(serde_json::from_str::<SetIn>(r#"{"id":"set-a","name":"x","roles":{"Help":{"file":"src-a.cur"}}}"#).is_err());
    let st = CursorState { sets: builtin_sets(), active: None, size: 32 };
    let v = serde_json::to_value(&st).unwrap();
    let arrow = &v["sets"][0]["roles"]["Arrow"];
    assert_eq!(arrow["kind"], "cur");
    assert_eq!(arrow["hotspot"], serde_json::json!([5, 3]));
    assert!(arrow["preview"].as_str().unwrap().starts_with("data:image/png;base64,"));
    assert_eq!(v["sets"][0]["builtin"], true);
    assert!(v["active"].is_null());
}

#[test]
fn cleanup_and_stale_active() {
    let dir = std::env::temp_dir().join(format!("wisp-cursor-test-{}", unique()));
    std::fs::create_dir_all(&dir).unwrap();
    for f in ["src-keep.png", "src-old.png", "src-draft.cur", "applied-1-Arrow.cur", "applied-2-Arrow.cur", "sets.json"] {
        std::fs::write(dir.join(f), b"x").unwrap();
    }
    let img = StoredImg { file: "src-keep.png".into(), kind: Kind::Png, hotspot: [0, 0], w: 1, h: 1 };
    let data = Data {
        active: Some("set-gone".into()),
        size: 32,
        sets: vec![StoredSet { id: "set-a".into(), name: "A".into(), roles: [(Role::Arrow, img)].into() }],
        applied: vec!["applied-2-Arrow.cur".into()],
    };
    let inner = Inner { dir: dir.clone(), data, pending: ["src-draft.cur".to_string()].into() };
    inner.cleanup();
    let left: HashSet<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    assert_eq!(left, ["src-keep.png", "src-draft.cur", "applied-2-Arrow.cur", "sets.json"].map(String::from).into());
    assert_eq!(inner.active(), None);
    let _ = std::fs::remove_dir_all(&dir);
}
