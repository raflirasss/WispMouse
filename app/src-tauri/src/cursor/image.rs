//! Reading, resizing and writing .cur, .ani and .png files.

use super::*;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Rgba {
    pub(super) w: u32,
    pub(super) h: u32,
    /// straight (not premultiplied) RGBA
    pub(super) px: Vec<u8>,
}

pub(super) fn png_size(bytes: &[u8]) -> Option<(u32, u32)> {
    if bytes.len() < 24 || &bytes[..8] != b"\x89PNG\r\n\x1a\n" || &bytes[12..16] != b"IHDR" {
        return None;
    }
    Some((u32::from_be_bytes(bytes[16..20].try_into().ok()?), u32::from_be_bytes(bytes[20..24].try_into().ok()?)))
}

pub(super) fn decode_png(bytes: &[u8]) -> Result<Rgba, String> {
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

pub(super) fn encode_png(img: &Rgba) -> Vec<u8> {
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
pub(super) fn recolor(shape: &Rgba, fill: [u8; 3], outline: [u8; 3]) -> Rgba {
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
pub(super) fn pad_square(img: &Rgba) -> Rgba {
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
pub(super) fn resize(img: &Rgba, s: u32) -> Rgba {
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
pub(super) fn build_cur(entries: &[(Rgba, [u32; 2])]) -> Vec<u8> {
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
pub(super) fn multi_size_cur(img: &Rgba, hot: [u32; 2]) -> Vec<u8> {
    let sq = pad_square(img);
    let entries: Vec<(Rgba, [u32; 2])> =
        SIZES.iter().map(|&s| (resize(&sq, s), [scale_hot(hot[0], sq.w, s), scale_hot(hot[1], sq.w, s)])).collect();
    build_cur(&entries)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Entry {
    pub(super) w: u32,
    pub(super) h: u32,
    pub(super) hot: [u32; 2],
}

/// Checks an icon directory (type 2 = cursor; `allow_icon` also takes type 1, for .ani frames).
pub(super) fn parse_icondir(b: &[u8], allow_icon: bool) -> Option<Vec<Entry>> {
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
pub(super) fn main_entry(entries: &[Entry]) -> Entry {
    *entries.iter().max_by_key(|e| e.w * e.h).expect("at least one entry")
}

/// First frame of an .ani (RIFF "ACON", LIST "fram", chunk "icon").
pub(super) fn ani_first_frame(b: &[u8]) -> Option<Vec<Entry>> {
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
pub(super) fn inspect(kind: Kind, bytes: &[u8]) -> Result<(u32, u32, [u32; 2]), String> {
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
pub(super) fn patch_cur_hotspot(bytes: &[u8], hot: [u32; 2]) -> Option<Vec<u8>> {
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

pub(super) fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(super) fn preview_of(kind: Kind, bytes: &[u8]) -> Option<String> {
    match kind {
        Kind::Png => Some(format!("data:image/png;base64,{}", b64(bytes))),
        Kind::Cur => Some(format!("data:image/x-icon;base64,{}", b64(bytes))),
        Kind::Ani => None,
    }
}
