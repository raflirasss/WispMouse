//! Custom cursors (the "Kursor" tab): cursor sets made of .cur / .ani / .png per Windows role.
//!
//! How it works (see docs/cursor-api.md and docs/custom-cursor-analysis.md):
//! - apply = every role written to `HKCU\Control Panel\Cursors`, then `SPI_SETCURSORS`, then each role is
//!   loaded at `CursorBaseSize` and handed to `SetSystemCursor` so the size shows at once;
//! - "Bawaan Windows" = the Windows Aero system scheme, written in full;
//! - PNG and built-in pictures become a multi-size .cur (32..128 px) with the hotspot scaled per entry;
//! - nothing runs while idle: work happens only inside these commands.
//!
//! Nothing from the webview is trusted: file names, sizes and kinds are read from Rust's own files.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use base64::Engine;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

const MAX_FILE: usize = 512 * 1024;
const MAX_PX: u32 = 256;
/// Entries of every .cur that Rust builds (Windows picks the one nearest to CursorBaseSize).
const SIZES: [u32; 5] = [32, 48, 64, 96, 128];
const MAX_NAME: usize = 60;

// ---------------------------------------------------------------- roles

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Role {
    Arrow,
    Hand,
    IBeam,
    Wait,
    AppStarting,
    Crosshair,
    SizeAll,
    No,
    SizeWE,
    SizeNS,
    SizeNWSE,
    SizeNESW,
}

pub const ROLES: [Role; 12] = [
    Role::Arrow,
    Role::Hand,
    Role::IBeam,
    Role::Wait,
    Role::AppStarting,
    Role::Crosshair,
    Role::SizeAll,
    Role::No,
    Role::SizeWE,
    Role::SizeNS,
    Role::SizeNWSE,
    Role::SizeNESW,
];

impl Role {
    /// Name of the value under HKCU\Control Panel\Cursors.
    pub fn name(self) -> &'static str {
        match self {
            Role::Arrow => "Arrow",
            Role::Hand => "Hand",
            Role::IBeam => "IBeam",
            Role::Wait => "Wait",
            Role::AppStarting => "AppStarting",
            Role::Crosshair => "Crosshair",
            Role::SizeAll => "SizeAll",
            Role::No => "No",
            Role::SizeWE => "SizeWE",
            Role::SizeNS => "SizeNS",
            Role::SizeNWSE => "SizeNWSE",
            Role::SizeNESW => "SizeNESW",
        }
    }
    fn from_name(s: &str) -> Option<Role> {
        ROLES.into_iter().find(|r| r.name() == s)
    }
}

/// Every value Wispmouse writes on apply/reset: (registry name, Windows Aero value, OCR_* id for SetSystemCursor).
/// IBeam and Crosshair are empty in the system scheme (= the built-in system cursors), as Windows writes them.
const SCHEME: [(&str, &str, u32); 17] = [
    ("Arrow", "%SystemRoot%\\cursors\\aero_arrow.cur", 32512),
    ("Hand", "%SystemRoot%\\cursors\\aero_link.cur", 32649),
    ("IBeam", "", 32513),
    ("Wait", "%SystemRoot%\\cursors\\aero_busy.ani", 32514),
    ("AppStarting", "%SystemRoot%\\cursors\\aero_working.ani", 32650),
    ("Crosshair", "", 32515),
    ("SizeAll", "%SystemRoot%\\cursors\\aero_move.cur", 32646),
    ("No", "%SystemRoot%\\cursors\\aero_unavail.cur", 32648),
    ("SizeWE", "%SystemRoot%\\cursors\\aero_ew.cur", 32644),
    ("SizeNS", "%SystemRoot%\\cursors\\aero_ns.cur", 32645),
    ("SizeNWSE", "%SystemRoot%\\cursors\\aero_nwse.cur", 32642),
    ("SizeNESW", "%SystemRoot%\\cursors\\aero_nesw.cur", 32643),
    ("Help", "%SystemRoot%\\cursors\\aero_helpsel.cur", 32651),
    ("NWPen", "%SystemRoot%\\cursors\\aero_pen.cur", 32631),
    ("UpArrow", "%SystemRoot%\\cursors\\aero_up.cur", 32516),
    ("Person", "%SystemRoot%\\cursors\\aero_person.cur", 32672),
    ("Pin", "%SystemRoot%\\cursors\\aero_pin.cur", 32671),
];

// ---------------------------------------------------------------- data shapes (match app/src/types.ts)

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Cur,
    Ani,
    Png,
}

/// One image as stored in sets.json (no preview).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct StoredImg {
    file: String,
    kind: Kind,
    hotspot: [u32; 2],
    w: u32,
    h: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredSet {
    id: String,
    name: String,
    roles: BTreeMap<Role, StoredImg>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Data {
    active: Option<String>,
    size: u32,
    sets: Vec<StoredSet>,
    /// files the registry points to now (applied-*)
    #[serde(default)]
    applied: Vec<String>,
}

/// `CursorImg` for the window.
#[derive(Clone, Debug, Serialize)]
pub struct ImgOut {
    file: String,
    kind: Kind,
    hotspot: [u32; 2],
    w: u32,
    h: u32,
    preview: Option<String>,
}

/// `CursorSet` for the window.
#[derive(Clone, Debug, Serialize)]
pub struct SetOut {
    id: String,
    name: String,
    builtin: bool,
    roles: BTreeMap<Role, ImgOut>,
}

/// `CursorState` for the window.
#[derive(Clone, Debug, Serialize)]
pub struct CursorState {
    sets: Vec<SetOut>,
    active: Option<String>,
    size: u32,
}

/// What the window sends on save. Only `file` and `hotspot` are used; kind/w/h/preview are read again from the file.
#[derive(Clone, Debug, Deserialize)]
pub struct ImgIn {
    file: String,
    #[serde(default)]
    hotspot: [f64; 2],
}

#[derive(Clone, Debug, Deserialize)]
pub struct SetIn {
    id: String,
    name: String,
    #[serde(default)]
    roles: BTreeMap<Role, ImgIn>,
}

// ---------------------------------------------------------------- built-in sets

/// (id, name, fill, outline): the same themes as THEMES in app/src/mock.ts
const THEMES: [(&str, &str, [u8; 3], [u8; 3]); 6] = [
    ("wisp-green", "Wisp hijau", [0xb6, 0xf3, 0x6b], [0x0d, 0x0f, 0x0c]),
    ("snow", "Salju", [0xff, 0xff, 0xff], [0x16, 0x18, 0x1a]),
    ("ink", "Tinta", [0x14, 0x14, 0x14], [0xff, 0xff, 0xff]),
    ("neon-pink", "Neon pink", [0xff, 0x5f, 0xd2], [0x1d, 0x0a, 0x18]),
    ("sky", "Langit", [0x5e, 0xc8, 0xff], [0x06, 0x13, 0x1c]),
    ("marker", "Stabilo", [0xff, 0xe1, 0x4d], [0x1c, 0x17, 0x00]),
];

/// Click point of each built-in shape, in 32 px units (SHAPES[r].hot in mock.ts).
fn shape_hot(r: Role) -> [u32; 2] {
    match r {
        Role::Arrow => [5, 3],
        Role::Hand => [13, 3],
        Role::AppStarting => [4, 2],
        _ => [16, 16],
    }
}

/// Two-tone 128 px drawings (fill = red, outline = blue), made by tools/cursor-shapes.py.
fn shape_png(r: Role) -> &'static [u8] {
    match r {
        Role::Arrow => include_bytes!("../cursors/shape-Arrow.png"),
        Role::Hand => include_bytes!("../cursors/shape-Hand.png"),
        Role::IBeam => include_bytes!("../cursors/shape-IBeam.png"),
        Role::Wait => include_bytes!("../cursors/shape-Wait.png"),
        Role::AppStarting => include_bytes!("../cursors/shape-AppStarting.png"),
        Role::Crosshair => include_bytes!("../cursors/shape-Crosshair.png"),
        Role::SizeAll => include_bytes!("../cursors/shape-SizeAll.png"),
        Role::No => include_bytes!("../cursors/shape-No.png"),
        Role::SizeWE => include_bytes!("../cursors/shape-SizeWE.png"),
        Role::SizeNS => include_bytes!("../cursors/shape-SizeNS.png"),
        Role::SizeNWSE => include_bytes!("../cursors/shape-SizeNWSE.png"),
        Role::SizeNESW => include_bytes!("../cursors/shape-SizeNESW.png"),
    }
}

fn is_builtin_id(id: &str) -> bool {
    THEMES.iter().any(|t| t.0 == id)
}

fn builtin_file(theme: &str, r: Role) -> String {
    format!("bi-{theme}-{}.cur", r.name())
}

/// `bi-<theme>-<Role>.cur` → (theme index, role), only for real built-ins.
fn parse_builtin_file(file: &str) -> Option<(usize, Role)> {
    let rest = file.strip_prefix("bi-")?.strip_suffix(".cur")?;
    let (theme, role) = rest.rsplit_once('-')?;
    let ti = THEMES.iter().position(|t| t.0 == theme)?;
    Some((ti, Role::from_name(role)?))
}

/// Built-in picture recoloured for a theme, 128 px straight RGBA.
fn builtin_rgba(theme: usize, r: Role) -> Rgba {
    let shape = decode_png(shape_png(r)).expect("built-in cursor shape");
    recolor(&shape, THEMES[theme].2, THEMES[theme].3)
}

fn builtin_previews() -> &'static HashMap<(usize, Role), String> {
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

fn builtin_img(ti: usize, r: Role, hotspot: [u32; 2]) -> ImgOut {
    ImgOut {
        file: builtin_file(THEMES[ti].0, r),
        kind: Kind::Cur,
        hotspot: [hotspot[0].min(31), hotspot[1].min(31)],
        w: 32,
        h: 32,
        preview: builtin_previews().get(&(ti, r)).cloned(),
    }
}

fn builtin_sets() -> Vec<SetOut> {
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

// ---------------------------------------------------------------- validation (pure)

/// Ids of the user's own sets: the window makes them as `set-<base36>`.
pub fn valid_set_id(id: &str) -> bool {
    id.strip_prefix("set-").is_some_and(|s| (1..=24).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

/// A source file name Rust made itself: `src-<a-z0-9>.<cur|ani|png>`, nothing else (no separators, no `..`).
pub fn valid_src_name(file: &str) -> bool {
    let Some(rest) = file.strip_prefix("src-") else { return false };
    let Some((stem, ext)) = rest.rsplit_once('.') else { return false };
    (1..=32).contains(&stem.len())
        && stem.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && matches!(ext, "cur" | "ani" | "png")
}

/// Set name: control characters dropped, trimmed, at most 60 characters.
pub fn clean_name(name: &str) -> Option<String> {
    let s: String = name.chars().filter(|c| !c.is_control()).collect();
    let s: String = s.trim().chars().take(MAX_NAME).collect();
    let s = s.trim_end().to_string();
    (!s.is_empty()).then_some(s)
}

/// Hotspot from the window, clamped to the picture (NaN or negative = 0).
pub fn clamp_hotspot(h: [f64; 2], w: u32, hgt: u32) -> [u32; 2] {
    let c = |v: f64, max: u32| if v.is_finite() && v > 0.0 { (v.round() as u64).min(max.saturating_sub(1) as u64) as u32 } else { 0 };
    [c(h[0], w), c(h[1], hgt)]
}

fn ext_of(name: &str) -> Option<Kind> {
    match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "cur" => Some(Kind::Cur),
        "ani" => Some(Kind::Ani),
        "png" => Some(Kind::Png),
        _ => None,
    }
}

fn kind_ext(k: Kind) -> &'static str {
    match k {
        Kind::Cur => "cur",
        Kind::Ani => "ani",
        Kind::Png => "png",
    }
}

// ---------------------------------------------------------------- pictures

#[derive(Clone, Debug, PartialEq)]
struct Rgba {
    w: u32,
    h: u32,
    /// straight (not premultiplied) RGBA
    px: Vec<u8>,
}

fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    Some((u32::from_be_bytes(bytes[16..20].try_into().ok()?), u32::from_be_bytes(bytes[20..24].try_into().ok()?)))
}

fn decode_png(bytes: &[u8]) -> Result<Rgba, String> {
    let bad = || "File ini bukan gambar kursor yang valid.".to_string();
    let (w, h) = png_size(bytes).ok_or_else(bad)?;
    if w == 0 || h == 0 {
        return Err(bad());
    }
    if w > MAX_PX || h > MAX_PX {
        return Err("Gambar terlalu besar (maksimal 256 × 256 piksel).".into());
    }
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::normalize_to_color8());
    let mut reader = dec.read_info().map_err(|_| bad())?;
    let mut buf = vec![0; reader.output_buffer_size().ok_or_else(bad)?];
    let info = reader.next_frame(&mut buf).map_err(|_| bad())?;
    let n = (info.width * info.height) as usize;
    let src = &buf[..info.buffer_size()];
    let px: Vec<u8> = match info.color_type {
        png::ColorType::Rgba => src.to_vec(),
        png::ColorType::Rgb => src.chunks_exact(3).flat_map(|p| [p[0], p[1], p[2], 255]).collect(),
        png::ColorType::GrayscaleAlpha => src.chunks_exact(2).flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Grayscale => src.iter().flat_map(|&g| [g, g, g, 255]).collect(),
        _ => return Err(bad()),
    };
    if px.len() != n * 4 {
        return Err(bad());
    }
    Ok(Rgba { w: info.width, h: info.height, px })
}

fn encode_png(img: &Rgba) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, img.w, img.h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().expect("png header");
    wr.write_image_data(&img.px).expect("png data");
    drop(wr);
    out
}

/// Two-tone shape (premultiplied red = fill weight, blue = outline weight) → theme colours.
fn recolor(shape: &Rgba, fill: [u8; 3], outline: [u8; 3]) -> Rgba {
    let mut px = Vec::with_capacity(shape.px.len());
    for p in shape.px.chunks_exact(4) {
        let a = p[3] as u32;
        if a == 0 {
            px.extend_from_slice(&[0, 0, 0, 0]);
            continue;
        }
        let wf = p[0] as u32 * a / 255; // premultiplied weights
        let wo = p[2] as u32 * a / 255;
        for c in 0..3 {
            let pre = (wf * fill[c] as u32 + wo * outline[c] as u32) / 255;
            px.push((pre * 255 / a).min(255) as u8);
        }
        px.push(a as u8);
    }
    Rgba { w: shape.w, h: shape.h, px }
}

/// Pad to a square on the right and bottom (keeps the hotspot where it is).
fn pad_square(img: &Rgba) -> Rgba {
    let s = img.w.max(img.h);
    if img.w == img.h {
        return img.clone();
    }
    let mut px = vec![0u8; (s * s * 4) as usize];
    for y in 0..img.h {
        let from = (y * img.w * 4) as usize;
        let to = (y * s * 4) as usize;
        px[to..to + (img.w * 4) as usize].copy_from_slice(&img.px[from..from + (img.w * 4) as usize]);
    }
    Rgba { w: s, h: s, px }
}

/// Square picture to `s` px: area average when shrinking (on premultiplied values), nearest when growing.
fn resize(img: &Rgba, s: u32) -> Rgba {
    let n = img.w;
    debug_assert_eq!(img.w, img.h);
    if s == n {
        return img.clone();
    }
    let mut px = vec![0u8; (s * s * 4) as usize];
    if s > n {
        for y in 0..s {
            for x in 0..s {
                let sx = x * n / s;
                let sy = y * n / s;
                let i = ((sy * n + sx) * 4) as usize;
                let o = ((y * s + x) * 4) as usize;
                px[o..o + 4].copy_from_slice(&img.px[i..i + 4]);
            }
        }
        return Rgba { w: s, h: s, px };
    }
    let scale = n as f64 / s as f64;
    for y in 0..s {
        let (y0, y1) = (y as f64 * scale, (y + 1) as f64 * scale);
        for x in 0..s {
            let (x0, x1) = (x as f64 * scale, (x + 1) as f64 * scale);
            let mut acc = [0f64; 4];
            let mut area = 0f64;
            let mut sy = y0.floor() as u32;
            while (sy as f64) < y1 && sy < n {
                let wy = (y1.min(sy as f64 + 1.0) - y0.max(sy as f64)).max(0.0);
                let mut sx = x0.floor() as u32;
                while (sx as f64) < x1 && sx < n {
                    let wx = (x1.min(sx as f64 + 1.0) - x0.max(sx as f64)).max(0.0);
                    let wgt = wx * wy;
                    let i = ((sy * n + sx) * 4) as usize;
                    let a = img.px[i + 3] as f64 / 255.0;
                    for c in 0..3 {
                        acc[c] += img.px[i + c] as f64 * a * wgt;
                    }
                    acc[3] += a * wgt;
                    area += wgt;
                    sx += 1;
                }
                sy += 1;
            }
            let o = ((y * s + x) * 4) as usize;
            let a = if area > 0.0 { acc[3] / area } else { 0.0 };
            if a > 0.0 {
                for c in 0..3 {
                    px[o + c] = (acc[c] / area / a).round().clamp(0.0, 255.0) as u8;
                }
            }
            px[o + 3] = (a * 255.0).round().clamp(0.0, 255.0) as u8;
        }
    }
    Rgba { w: s, h: s, px }
}

/// Hotspot of a `from`-px picture scaled to a `to`-px entry.
pub fn scale_hot(v: u32, from: u32, to: u32) -> u32 {
    if from == 0 {
        return 0;
    }
    ((v as f64 * to as f64 / from as f64).round() as u32).min(to.saturating_sub(1))
}

/// A .cur with one 32-bit BGRA entry per picture: (square picture, hotspot in that picture's pixels).
fn build_cur(entries: &[(Rgba, [u32; 2])]) -> Vec<u8> {
    let mut images: Vec<Vec<u8>> = Vec::new();
    for (img, _) in entries {
        let (w, h) = (img.w, img.h);
        let mask_row = w.div_ceil(32) * 4;
        let mut d = Vec::new();
        for v in [40u32, w, h * 2] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d.extend_from_slice(&1u16.to_le_bytes()); // planes
        d.extend_from_slice(&32u16.to_le_bytes()); // bits
        d.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        d.extend_from_slice(&(w * h * 4 + mask_row * h).to_le_bytes());
        d.extend_from_slice(&[0u8; 16]);
        for y in (0..h).rev() {
            for x in 0..w {
                let i = ((y * w + x) * 4) as usize;
                d.extend_from_slice(&[img.px[i + 2], img.px[i + 1], img.px[i], img.px[i + 3]]);
            }
        }
        for y in (0..h).rev() {
            let mut row = vec![0u8; mask_row as usize];
            for x in 0..w {
                if img.px[((y * w + x) * 4 + 3) as usize] == 0 {
                    row[(x / 8) as usize] |= 0x80 >> (x % 8);
                }
            }
            d.extend_from_slice(&row);
        }
        images.push(d);
    }
    let mut out = Vec::new();
    out.extend_from_slice(&[0, 0, 2, 0]);
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    let mut offset = 6 + 16 * entries.len() as u32;
    for ((img, hot), data) in entries.iter().zip(&images) {
        out.push(if img.w >= 256 { 0 } else { img.w as u8 });
        out.push(if img.h >= 256 { 0 } else { img.h as u8 });
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&(hot[0] as u16).to_le_bytes());
        out.extend_from_slice(&(hot[1] as u16).to_le_bytes());
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(&offset.to_le_bytes());
        offset += data.len() as u32;
    }
    for d in images {
        out.extend_from_slice(&d);
    }
    out
}

/// Multi-size .cur from one picture; `hot` is in the picture's own pixels.
fn multi_size_cur(img: &Rgba, hot: [u32; 2]) -> Vec<u8> {
    let sq = pad_square(img);
    let entries: Vec<(Rgba, [u32; 2])> =
        SIZES.iter().map(|&s| (resize(&sq, s), [scale_hot(hot[0], sq.w, s), scale_hot(hot[1], sq.w, s)])).collect();
    build_cur(&entries)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Entry {
    w: u32,
    h: u32,
    hot: [u32; 2],
}

/// Checks an icon directory (type 2 = cursor; `allow_icon` also takes type 1, for .ani frames).
fn parse_icondir(b: &[u8], allow_icon: bool) -> Option<Vec<Entry>> {
    let u16at = |i: usize| Some(u16::from_le_bytes(b.get(i..i + 2)?.try_into().ok()?));
    let u32at = |i: usize| Some(u32::from_le_bytes(b.get(i..i + 4)?.try_into().ok()?));
    let typ = u16at(2)?;
    if u16at(0)? != 0 || !(typ == 2 || (allow_icon && typ == 1)) {
        return None;
    }
    let n = u16at(4)? as usize;
    if n == 0 || n > 64 {
        return None;
    }
    let mut out = Vec::new();
    for i in 0..n {
        let e = 6 + 16 * i;
        let w = match *b.get(e)? {
            0 => 256,
            v => v as u32,
        };
        let h = match *b.get(e + 1)? {
            0 => 256,
            v => v as u32,
        };
        let size = u32at(e + 8)? as usize;
        let off = u32at(e + 12)? as usize;
        let data = b.get(off..off.checked_add(size)?)?;
        // the picture is a PNG or a BITMAPINFOHEADER
        if !(data.starts_with(b"\x89PNG") || data.get(..4) == Some(&40u32.to_le_bytes()[..])) {
            return None;
        }
        let hot = if typ == 2 { [u16at(e + 4)? as u32, u16at(e + 6)? as u32] } else { [0, 0] };
        out.push(Entry { w, h, hot });
    }
    Some(out)
}

/// The largest entry: `w`/`h` and the hotspot the window edits refer to it.
fn main_entry(entries: &[Entry]) -> Entry {
    *entries.iter().max_by_key(|e| e.w * e.h).expect("at least one entry")
}

/// First frame of an .ani (RIFF "ACON", LIST "fram", chunk "icon").
fn ani_first_frame(b: &[u8]) -> Option<Vec<Entry>> {
    if b.get(..4)? != b"RIFF" || b.get(8..12)? != b"ACON" {
        return None;
    }
    fn walk(b: &[u8], mut i: usize, end: usize, depth: u8) -> Option<Vec<Entry>> {
        while i + 8 <= end {
            let id = &b[i..i + 4];
            let len = u32::from_le_bytes(b[i + 4..i + 8].try_into().ok()?) as usize;
            let body = i + 8;
            let stop = body.checked_add(len)?.min(end);
            if id == b"icon" {
                return parse_icondir(&b[body..stop], true);
            }
            if id == b"LIST" && depth < 2 && stop >= body + 4 {
                if let Some(e) = walk(b, body + 4, stop, depth + 1) {
                    return Some(e);
                }
            }
            i = body.checked_add(len + (len & 1))?;
        }
        None
    }
    walk(b, 12, b.len(), 0)
}

/// Kind, size and hotspot read from the file itself.
fn inspect(kind: Kind, bytes: &[u8]) -> Result<(u32, u32, [u32; 2]), String> {
    let bad = || "File ini bukan gambar kursor yang valid.".to_string();
    let big = || "Gambar terlalu besar (maksimal 256 × 256 piksel).".to_string();
    match kind {
        Kind::Png => {
            let img = decode_png(bytes)?;
            Ok((img.w, img.h, [0, 0]))
        }
        Kind::Cur | Kind::Ani => {
            let entries = if kind == Kind::Cur { parse_icondir(bytes, false) } else { ani_first_frame(bytes) }.ok_or_else(bad)?;
            let e = main_entry(&entries);
            if e.w > MAX_PX || e.h > MAX_PX {
                return Err(big());
            }
            Ok((e.w, e.h, [e.hot[0].min(e.w - 1), e.hot[1].min(e.h - 1)]))
        }
    }
}

/// A .cur with every entry's hotspot set from `hot` (given for the largest entry), image data untouched.
fn patch_cur_hotspot(bytes: &[u8], hot: [u32; 2]) -> Option<Vec<u8>> {
    let entries = parse_icondir(bytes, false)?;
    let m = main_entry(&entries);
    let mut out = bytes.to_vec();
    for (i, e) in entries.iter().enumerate() {
        let at = 6 + 16 * i + 4;
        let hx = scale_hot(hot[0].min(m.w - 1), m.w, e.w) as u16;
        let hy = scale_hot(hot[1].min(m.h - 1), m.h, e.h) as u16;
        out[at..at + 2].copy_from_slice(&hx.to_le_bytes());
        out[at + 2..at + 4].copy_from_slice(&hy.to_le_bytes());
    }
    Some(out)
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn preview_of(kind: Kind, bytes: &[u8]) -> Option<String> {
    match kind {
        Kind::Png => Some(format!("data:image/png;base64,{}", b64(bytes))),
        Kind::Cur => Some(format!("data:image/x-icon;base64,{}", b64(bytes))),
        Kind::Ani => None,
    }
}

// ---------------------------------------------------------------- registry (pure plan + replaceable root)

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegVal {
    Sz(String),
    Expand(String),
    Dword(u32),
}

/// Values for applying a set: `paths` holds the role files Rust built; every other role gets its Aero value.
pub fn apply_values(paths: &BTreeMap<Role, String>, size: u32) -> Vec<(String, RegVal)> {
    let mut v: Vec<(String, RegVal)> = SCHEME
        .iter()
        .map(|&(name, aero, _)| {
            let val = Role::from_name(name).and_then(|r| paths.get(&r)).cloned().unwrap_or_else(|| aero.to_string());
            (name.to_string(), RegVal::Expand(val))
        })
        .collect();
    v.push(("Scheme Source".into(), RegVal::Dword(0)));
    v.push((String::new(), RegVal::Sz(String::new())));
    v.push(("CursorBaseSize".into(), RegVal::Dword(size)));
    v
}

/// Values for "Bawaan Windows": the Windows Aero system scheme in full.
pub fn default_values(size: u32) -> Vec<(String, RegVal)> {
    let mut v: Vec<(String, RegVal)> = SCHEME.iter().map(|&(name, aero, _)| (name.to_string(), RegVal::Expand(aero.into()))).collect();
    v.push(("Scheme Source".into(), RegVal::Dword(2)));
    v.push((String::new(), RegVal::Sz("Windows Aero".into())));
    v.push(("CursorBaseSize".into(), RegVal::Dword(size)));
    v
}

/// The cursor key. Real code uses HKCU\Control Panel\Cursors; tests use `MemReg`.
pub trait Reg {
    fn set(&mut self, name: &str, val: &RegVal) -> Result<(), String>;
    fn get_str(&self, name: &str) -> Option<String>;
    fn get_dword(&self, name: &str) -> Option<u32>;
}

pub fn write_values(reg: &mut dyn Reg, vals: &[(String, RegVal)]) -> Result<(), String> {
    vals.iter().try_for_each(|(n, v)| reg.set(n, v))
}

/// `%SystemRoot%` expanded (the only variable Wispmouse writes).
fn expand(path: &str) -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let lower = path.to_ascii_lowercase();
    match lower.find("%systemroot%") {
        Some(i) => format!("{}{}{}", &path[..i], root, &path[i + "%systemroot%".len()..]),
        None => path.to_string(),
    }
}

#[cfg(windows)]
mod win {
    use super::{Reg, RegVal, SCHEME};
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE,
        REG_DWORD, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        LoadImageW, SetSystemCursor, SystemParametersInfoW, IMAGE_CURSOR, LR_LOADFROMFILE, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
        SPI_SETCURSORS,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// An open registry key under a root (HKCU\Control Panel\Cursors in the app).
    pub struct WinReg(HKEY);

    impl WinReg {
        pub fn open(root: HKEY, path: &str) -> Result<WinReg, String> {
            let mut h: HKEY = std::ptr::null_mut();
            let p = wide(path);
            let r = unsafe {
                RegCreateKeyExW(
                    root,
                    p.as_ptr(),
                    0,
                    std::ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE | KEY_QUERY_VALUE,
                    std::ptr::null(),
                    &mut h,
                    std::ptr::null_mut(),
                )
            };
            if r != ERROR_SUCCESS {
                return Err(format!("Registry kursor tidak bisa dibuka (kode {r})."));
            }
            Ok(WinReg(h))
        }
        pub fn cursors() -> Result<WinReg, String> {
            WinReg::open(HKEY_CURRENT_USER, "Control Panel\\Cursors")
        }
    }

    impl Drop for WinReg {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }

    impl Reg for WinReg {
        fn set(&mut self, name: &str, val: &RegVal) -> Result<(), String> {
            let n = wide(name);
            let r = unsafe {
                match val {
                    RegVal::Sz(s) | RegVal::Expand(s) => {
                        let d = wide(s);
                        let typ = if matches!(val, RegVal::Sz(_)) { REG_SZ } else { REG_EXPAND_SZ };
                        RegSetValueExW(self.0, n.as_ptr(), 0, typ, d.as_ptr() as *const u8, (d.len() * 2) as u32)
                    }
                    RegVal::Dword(v) => RegSetValueExW(self.0, n.as_ptr(), 0, REG_DWORD, v.to_le_bytes().as_ptr(), 4),
                }
            };
            if r != ERROR_SUCCESS {
                return Err(format!("Gagal menulis registry kursor \"{name}\" (kode {r})."));
            }
            Ok(())
        }
        fn get_str(&self, name: &str) -> Option<String> {
            let n = wide(name);
            let mut buf = vec![0u16; 1024];
            let mut len = (buf.len() * 2) as u32;
            let mut typ = 0u32;
            let r = unsafe { RegQueryValueExW(self.0, n.as_ptr(), std::ptr::null(), &mut typ, buf.as_mut_ptr() as *mut u8, &mut len) };
            if r != ERROR_SUCCESS || (typ != REG_SZ && typ != REG_EXPAND_SZ) {
                return None;
            }
            let s = String::from_utf16_lossy(&buf[..(len as usize / 2).min(buf.len())]);
            Some(s.trim_end_matches('\0').to_string())
        }
        fn get_dword(&self, name: &str) -> Option<u32> {
            let n = wide(name);
            let mut v = 0u32;
            let mut len = 4u32;
            let mut typ = 0u32;
            let r = unsafe { RegQueryValueExW(self.0, n.as_ptr(), std::ptr::null(), &mut typ, &mut v as *mut u32 as *mut u8, &mut len) };
            (r == ERROR_SUCCESS && typ == REG_DWORD).then_some(v)
        }
    }

    /// Tell Windows to reload the cursors from the registry, then load every role at `size` px right away.
    /// The system owns a handle given to SetSystemCursor, so it is not destroyed here.
    pub fn reload(reg: &dyn Reg, size: u32) {
        unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, std::ptr::null_mut(), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) };
        for &(name, _, ocr) in SCHEME.iter() {
            let Some(path) = reg.get_str(name).filter(|p| !p.is_empty()) else { continue };
            let p = wide(&super::expand(&path));
            let h = unsafe { LoadImageW(std::ptr::null_mut(), p.as_ptr(), IMAGE_CURSOR, size as i32, size as i32, LR_LOADFROMFILE) };
            if !h.is_null() {
                unsafe { SetSystemCursor(h, ocr) };
            }
        }
    }
}

// ---------------------------------------------------------------- storage

struct Inner {
    dir: PathBuf,
    data: Data,
    /// imported this run but not saved in a set yet (the draft that uses them may still be open)
    pending: HashSet<String>,
}

static STATE: Mutex<Option<Inner>> = Mutex::new(None);

fn unique() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!("{}{}", base36(t), base36(n as u128))
}

fn base36(mut v: u128) -> String {
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut s = Vec::new();
    loop {
        s.push(digits[(v % 36) as usize]);
        v /= 36;
        if v == 0 {
            break;
        }
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

fn load_data(dir: &Path) -> Data {
    let read = std::fs::read(dir.join("sets.json")).ok().and_then(|b| serde_json::from_slice::<Data>(&b).ok());
    read.unwrap_or_else(|| {
        // first run: start from the size Windows already uses
        #[cfg(windows)]
        let size = win::WinReg::cursors().ok().and_then(|r| r.get_dword("CursorBaseSize")).unwrap_or(32);
        #[cfg(not(windows))]
        let size = 32;
        Data { active: None, size: size.clamp(32, 256), sets: Vec::new(), applied: Vec::new() }
    })
}

impl Inner {
    fn persist(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let tmp = self.dir.join("sets.json.tmp");
        let json = serde_json::to_vec_pretty(&self.data).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, json).map_err(|e| format!("Set kursor gagal disimpan: {e}"))?;
        std::fs::rename(&tmp, self.dir.join("sets.json")).map_err(|e| format!("Set kursor gagal disimpan: {e}"))
    }

    fn user_set(&self, id: &str) -> Option<&StoredSet> {
        self.data.sets.iter().find(|s| s.id == id)
    }

    /// `active` only if that set still exists.
    fn active(&self) -> Option<String> {
        self.data.active.clone().filter(|id| is_builtin_id(id) || self.user_set(id).is_some())
    }

    fn view(&self) -> CursorState {
        let mut sets = builtin_sets();
        for s in &self.data.sets {
            let roles = s
                .roles
                .iter()
                .map(|(&r, img)| {
                    let out = match parse_builtin_file(&img.file) {
                        Some((ti, br)) => builtin_img(ti, br, img.hotspot),
                        None => ImgOut {
                            file: img.file.clone(),
                            kind: img.kind,
                            hotspot: img.hotspot,
                            w: img.w,
                            h: img.h,
                            preview: std::fs::read(self.dir.join(&img.file)).ok().and_then(|b| preview_of(img.kind, &b)),
                        },
                    };
                    (r, out)
                })
                .collect();
            sets.push(SetOut { id: s.id.clone(), name: s.name.clone(), builtin: false, roles });
        }
        CursorState { sets, active: self.active(), size: self.data.size }
    }

    /// Check one image from the window against Rust's own files.
    fn check_img(&self, role: Role, img: &ImgIn) -> Result<StoredImg, String> {
        let missing = || format!("File kursor untuk \"{}\" tidak ditemukan. Muat ulang filenya.", role.name());
        if parse_builtin_file(&img.file).is_some() {
            return Ok(StoredImg { file: img.file.clone(), kind: Kind::Cur, hotspot: clamp_hotspot(img.hotspot, 32, 32), w: 32, h: 32 });
        }
        if !valid_src_name(&img.file) {
            return Err(missing());
        }
        let kind = ext_of(&img.file).ok_or_else(missing)?;
        let bytes = std::fs::read(self.dir.join(&img.file)).map_err(|_| missing())?;
        let (w, h, own) = inspect(kind, &bytes)?;
        let hotspot = if kind == Kind::Ani { own } else { clamp_hotspot(img.hotspot, w, h) };
        Ok(StoredImg { file: img.file.clone(), kind, hotspot, w, h })
    }

    /// Delete src-* files no saved set uses (except this run's pending imports) and applied-* files the registry no longer uses.
    fn cleanup(&self) {
        let used: HashSet<&str> = self.data.sets.iter().flat_map(|s| s.roles.values().map(|i| i.file.as_str())).collect();
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let stale = if name.starts_with("src-") {
                !used.contains(name.as_str()) && !self.pending.contains(&name)
            } else if name.starts_with("applied-") {
                !self.data.applied.contains(&name)
            } else {
                false
            };
            if stale {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    /// Final file bytes for one role (hotspot and sizes applied) and its extension.
    fn build(&self, img: &StoredImg) -> Result<(Vec<u8>, &'static str), String> {
        if let Some((ti, r)) = parse_builtin_file(&img.file) {
            return Ok((multi_size_cur(&builtin_rgba(ti, r), [scale_hot(img.hotspot[0], 32, 128), scale_hot(img.hotspot[1], 32, 128)]), "cur"));
        }
        if !valid_src_name(&img.file) {
            return Err("Nama file kursor tidak valid.".into());
        }
        let bytes = std::fs::read(self.dir.join(&img.file)).map_err(|_| format!("File kursor {} hilang. Muat ulang filenya.", img.file))?;
        match img.kind {
            Kind::Png => Ok((multi_size_cur(&decode_png(&bytes)?, img.hotspot), "cur")),
            Kind::Cur => Ok((patch_cur_hotspot(&bytes, img.hotspot).ok_or("File .cur tidak valid.")?, "cur")),
            Kind::Ani => {
                ani_first_frame(&bytes).ok_or("File .ani tidak valid.")?;
                Ok((bytes, "ani"))
            }
        }
    }

    /// Roles of a set (built-in or the user's).
    fn roles_of(&self, id: &str) -> Option<BTreeMap<Role, StoredImg>> {
        if let Some(ti) = THEMES.iter().position(|t| t.0 == id) {
            return Some(
                ROLES
                    .iter()
                    .map(|&r| (r, StoredImg { file: builtin_file(THEMES[ti].0, r), kind: Kind::Cur, hotspot: shape_hot(r), w: 32, h: 32 }))
                    .collect(),
            );
        }
        self.user_set(id).map(|s| s.roles.clone())
    }

    fn apply(&mut self, id: &str) -> Result<(), String> {
        let roles = self.roles_of(id).ok_or("Set kursor ini sudah tidak ada.")?;
        if roles.is_empty() {
            return Err("Set ini masih kosong. Pilih file kursor dulu.".into());
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let gen = unique();
        let mut files = Vec::new();
        let mut paths = BTreeMap::new();
        let res = (|| {
            for (&r, img) in &roles {
                let (bytes, ext) = self.build(img)?;
                let name = format!("applied-{gen}-{}.{ext}", r.name());
                let path = self.dir.join(&name);
                std::fs::write(&path, bytes).map_err(|e| format!("File kursor gagal ditulis: {e}"))?;
                files.push(name);
                paths.insert(r, path.to_string_lossy().into_owned());
            }
            self.write_system(&apply_values(&paths, self.data.size))
        })();
        if let Err(e) = res {
            for f in &files {
                let _ = std::fs::remove_file(self.dir.join(f));
            }
            return Err(e);
        }
        self.data.applied = files;
        self.data.active = Some(id.to_string());
        self.persist()?;
        self.cleanup();
        Ok(())
    }

    fn reset(&mut self) -> Result<(), String> {
        self.write_system(&default_values(self.data.size))?;
        self.data.applied.clear();
        self.data.active = None;
        self.persist()?;
        self.cleanup();
        Ok(())
    }

    /// Registry, then SPI_SETCURSORS and the load pass.
    #[cfg(windows)]
    fn write_system(&self, vals: &[(String, RegVal)]) -> Result<(), String> {
        let mut reg = win::WinReg::cursors()?;
        write_values(&mut reg, vals)?;
        win::reload(&reg, self.data.size);
        Ok(())
    }
    #[cfg(not(windows))]
    fn write_system(&self, _vals: &[(String, RegVal)]) -> Result<(), String> {
        Err("Kursor kustom hanya untuk Windows.".into())
    }
}

fn with<T>(app: &AppHandle, f: impl FnOnce(&mut Inner) -> Result<T, String>) -> Result<T, String> {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        let dir = app.path().app_config_dir().map_err(|e| e.to_string())?.join("cursors");
        let data = load_data(&dir);
        *guard = Some(Inner { dir, data, pending: HashSet::new() });
    }
    f(guard.as_mut().expect("cursor state"))
}

// ---------------------------------------------------------------- commands (app/src/cursor.ts)

/// Sets (built-in first), the active one and the size. Reads only; no clean-up here (a draft may be open).
#[tauri::command]
pub async fn cursor_state(app: AppHandle) -> Result<CursorState, String> {
    with(&app, |s| Ok(s.view()))
}

/// Check and store a picked file (base64). The final .cur is built on apply.
#[tauri::command]
pub async fn cursor_import(app: AppHandle, name: String, data: String) -> Result<ImgOut, String> {
    let kind = ext_of(&name).ok_or("Format tidak didukung. Pakai .cur, .ani, atau .png.")?;
    if data.len() > MAX_FILE / 3 * 4 + 8 {
        return Err("File terlalu besar (maksimal 512 KB).".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).map_err(|_| "File tidak bisa dibaca.")?;
    if bytes.len() > MAX_FILE {
        return Err("File terlalu besar (maksimal 512 KB).".into());
    }
    let (w, h, hotspot) = inspect(kind, &bytes)?;
    with(&app, |s| {
        std::fs::create_dir_all(&s.dir).map_err(|e| e.to_string())?;
        let file = format!("src-{}.{}", unique(), kind_ext(kind));
        std::fs::write(s.dir.join(&file), &bytes).map_err(|e| format!("File gagal disimpan: {e}"))?;
        s.pending.insert(file.clone());
        Ok(ImgOut { file, kind, hotspot, w, h, preview: preview_of(kind, &bytes) })
    })
}

/// Save a user set. Built-in ids are refused; every file must be one Rust made.
#[tauri::command]
pub async fn cursor_save(app: AppHandle, set: SetIn) -> Result<CursorState, String> {
    if is_builtin_id(&set.id) {
        return Err("Set bawaan tidak bisa diubah. Buat salinannya dulu.".into());
    }
    if !valid_set_id(&set.id) {
        return Err("Id set kursor tidak valid.".into());
    }
    let name = clean_name(&set.name).ok_or("Beri nama set dulu.")?;
    with(&app, |s| {
        let roles = set.roles.iter().map(|(&r, img)| s.check_img(r, img).map(|i| (r, i))).collect::<Result<BTreeMap<_, _>, _>>()?;
        for img in roles.values() {
            s.pending.remove(&img.file);
        }
        let stored = StoredSet { id: set.id.clone(), name, roles };
        match s.data.sets.iter_mut().find(|x| x.id == set.id) {
            Some(x) => *x = stored,
            None => s.data.sets.push(stored),
        }
        s.persist()?;
        s.cleanup();
        Ok(s.view())
    })
}

/// Delete a user set; if it is on Windows, the Windows cursors come back first.
#[tauri::command]
pub async fn cursor_delete(app: AppHandle, id: String) -> Result<CursorState, String> {
    if is_builtin_id(&id) {
        return Err("Set bawaan tidak bisa dihapus.".into());
    }
    with(&app, |s| {
        if s.active().as_deref() == Some(id.as_str()) {
            s.reset()?;
        }
        s.data.sets.retain(|x| x.id != id);
        s.persist()?;
        s.cleanup();
        Ok(s.view())
    })
}

/// Put a saved set (built-in or the user's) on Windows.
#[tauri::command]
pub async fn cursor_apply(app: AppHandle, id: String) -> Result<CursorState, String> {
    with(&app, |s| {
        s.apply(&id)?;
        Ok(s.view())
    })
}

/// Back to the Windows Aero cursors.
#[tauri::command]
pub async fn cursor_reset(app: AppHandle) -> Result<CursorState, String> {
    with(&app, |s| {
        s.reset()?;
        Ok(s.view())
    })
}

/// One size for every cursor (CursorBaseSize, 32..256). The active set is rebuilt; otherwise the current cursors reload.
#[tauri::command]
pub async fn cursor_size(app: AppHandle, size: u32) -> Result<CursorState, String> {
    if !(32..=256).contains(&size) {
        return Err("Ukuran kursor harus 32 sampai 256 px.".into());
    }
    with(&app, |s| {
        let old = s.data.size;
        s.data.size = size;
        let res = match s.active() {
            Some(id) => s.apply(&id),
            None => s.write_system(&[("CursorBaseSize".into(), RegVal::Dword(size))]),
        };
        if let Err(e) = res {
            s.data.size = old;
            return Err(e);
        }
        s.persist()?;
        Ok(s.view())
    })
}

// ---------------------------------------------------------------- tests (no real registry, no system calls)

#[cfg(test)]
mod tests {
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
        // what cursor.ts sends: the full CursorImg with preview and extra fields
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
}
