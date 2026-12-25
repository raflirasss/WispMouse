//! The cursor sets that come with the app.

use super::*;

/// (id, name, fill, outline): the same themes as THEMES in app/src/preview/mock.ts
pub(super) const THEMES: [(&str, &str, [u8; 3], [u8; 3]); 6] = [
    ("wisp-green", "Wisp hijau", [0xb6, 0xf3, 0x6b], [0x0d, 0x0f, 0x0c]),
    ("snow", "Salju", [0xff, 0xff, 0xff], [0x16, 0x18, 0x1a]),
    ("ink", "Tinta", [0x14, 0x14, 0x14], [0xff, 0xff, 0xff]),
    ("neon-pink", "Neon pink", [0xff, 0x5f, 0xd2], [0x1d, 0x0a, 0x18]),
    ("sky", "Langit", [0x5e, 0xc8, 0xff], [0x06, 0x13, 0x1c]),
    ("marker", "Stabilo", [0xff, 0xe1, 0x4d], [0x1c, 0x17, 0x00]),
];

/// Click point of each built-in shape, in 32 px units (SHAPES[r].hot in preview/mock.ts).
pub(super) fn shape_hot(r: Role) -> [u32; 2] {
    match r {
        Role::Arrow => [5, 3],
        Role::Hand => [13, 3],
        Role::AppStarting => [4, 2],
        _ => [16, 16],
    }
}

/// Two-tone 128 px drawings (fill = red, outline = blue), made by tools/cursor-shapes.py.
pub(super) fn shape_png(r: Role) -> &'static [u8] {
    match r {
        Role::Arrow => include_bytes!("../../cursors/shape-Arrow.png"),
        Role::Hand => include_bytes!("../../cursors/shape-Hand.png"),
        Role::IBeam => include_bytes!("../../cursors/shape-IBeam.png"),
        Role::Wait => include_bytes!("../../cursors/shape-Wait.png"),
        Role::AppStarting => include_bytes!("../../cursors/shape-AppStarting.png"),
        Role::Crosshair => include_bytes!("../../cursors/shape-Crosshair.png"),
        Role::SizeAll => include_bytes!("../../cursors/shape-SizeAll.png"),
        Role::No => include_bytes!("../../cursors/shape-No.png"),
        Role::SizeWE => include_bytes!("../../cursors/shape-SizeWE.png"),
        Role::SizeNS => include_bytes!("../../cursors/shape-SizeNS.png"),
        Role::SizeNWSE => include_bytes!("../../cursors/shape-SizeNWSE.png"),
        Role::SizeNESW => include_bytes!("../../cursors/shape-SizeNESW.png"),
    }
}

pub(super) fn is_builtin_id(id: &str) -> bool {
    THEMES.iter().any(|t| t.0 == id)
}

pub(super) fn builtin_file(theme: &str, r: Role) -> String {
    format!("bi-{theme}-{}.cur", r.name())
}

/// `bi-<theme>-<Role>.cur` → (theme index, role), only for real built-ins.
pub(super) fn parse_builtin_file(file: &str) -> Option<(usize, Role)> {
    let rest = file.strip_prefix("bi-")?.strip_suffix(".cur")?;
    let (theme, role) = rest.rsplit_once('-')?;
    let ti = THEMES.iter().position(|t| t.0 == theme)?;
    Some((ti, Role::from_name(role)?))
}

/// Built-in picture recoloured for a theme, 128 px straight RGBA.
pub(super) fn builtin_rgba(theme: usize, r: Role) -> Rgba {
    let shape = decode_png(shape_png(r)).expect("built-in cursor shape");
    recolor(&shape, THEMES[theme].2, THEMES[theme].3)
}

pub(super) fn builtin_previews() -> &'static HashMap<(usize, Role), String> {
    static P: OnceLock<HashMap<(usize, Role), String>> = OnceLock::new();
    P.get_or_init(|| {
        let mut m = HashMap::new();
        for ti in 0..THEMES.len() {
            for r in ROLES {
                let small = resize(&builtin_rgba(ti, r), 32);
                m.insert((ti, r), format!("data:image/png;base64,{}", b64(&encode_png(&small))));
            }
        }
        m
    })
}

pub(super) fn builtin_img(ti: usize, r: Role, hotspot: [u32; 2]) -> ImgOut {
    ImgOut {
        file: builtin_file(THEMES[ti].0, r),
        kind: Kind::Cur,
        hotspot: [hotspot[0].min(31), hotspot[1].min(31)],
        w: 32,
        h: 32,
        preview: builtin_previews().get(&(ti, r)).cloned(),
    }
}

pub(super) fn builtin_sets() -> Vec<SetOut> {
    THEMES
        .iter()
        .enumerate()
        .map(|(ti, t)| SetOut {
            id: t.0.into(),
            name: t.1.into(),
            builtin: true,
            roles: ROLES.iter().map(|&r| (r, builtin_img(ti, r, shape_hot(r)))).collect(),
        })
        .collect()
}
