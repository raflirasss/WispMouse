//! What a popup shows: its picture and its text.

use super::*;

/// Battery with everything the battery popups need: how full (0..1), fill colour, outline colour,
/// a moving shine (charging), and a bolt (0..1 visible).
#[allow(clippy::too_many_arguments)]
pub(super) unsafe fn battery(hdc: HDC, x0: i32, cy: i32, s: f32, level: f32, fill_c: COLORREF, outline: COLORREF, shine: Option<f32>, bolt: f32) {
    let (bw, bh) = ((40.0 * s) as i32, (20.0 * s) as i32);
    let y0 = cy - bh / 2;
    let t = (2.0 * s).max(1.0) as i32;
    round(hdc, r(x0, y0, x0 + bw, y0 + bh), (6.0 * s) as i32, outline);
    round(hdc, r(x0 + t, y0 + t, x0 + bw - t, y0 + bh - t), (5.0 * s) as i32, pal().bg);
    round(hdc, r(x0 + bw + t / 2, y0 + bh / 3, x0 + bw + (4.0 * s) as i32, y0 + bh - bh / 3), (2.0 * s) as i32, outline);
    let (il, it, ir, ib) = (x0 + 2 * t, y0 + 2 * t, x0 + bw - 2 * t, y0 + bh - 2 * t);
    let fw = ((ir - il) as f32 * level.clamp(0.0, 1.0)).round() as i32;
    if fw > 0 {
        round(hdc, r(il, it, il + fw, ib), (2.5 * s) as i32, fill_c);
        if let Some(p) = shine {
            // a lighter band sweeping across the filled part
            let band = (10.0 * s) as i32;
            let x = il - band + ((fw + band) as f32 * p) as i32;
            let (a, b) = (x.max(il), (x + band).min(il + fw));
            if b > a {
                fill(hdc, r(a, it, b, ib), mix(fill_c, pal().white, 0.55));
            }
        }
    }
    if bolt > 0.01 {
        // lightning bolt over the battery
        let (cx, h) = (x0 + bw / 2, bh as f32 * 0.95);
        let p = |dx: f32, dy: f32| POINT { x: cx + (dx * h) as i32, y: cy + (dy * h) as i32 };
        let pts = [p(0.08, -0.5), p(-0.22, 0.06), p(-0.02, 0.06), p(-0.1, 0.5), p(0.22, -0.08), p(0.02, -0.08)];
        poly(hdc, &pts, mix(pal().bg, pal().white, bolt));
    }
}

/// The plug: left half (prongs) and right half (socket); `gap` 0 = joined.
pub(super) unsafe fn plug(hdc: HDC, x0: i32, cy: i32, s: f32, gap: f32, c: COLORREF, spark: f32) {
    let g = (gap * s) as i32;
    let mid = x0 + (32.0 * s) as i32;
    // left: body + two prongs
    let bl = mid - g / 2 - (6.0 * s) as i32;
    round(hdc, r(bl - (20.0 * s) as i32, cy - (8.0 * s) as i32, bl, cy + (8.0 * s) as i32), (4.0 * s) as i32, c);
    let pw = (2.0 * s).max(1.0) as i32;
    line(hdc, bl, cy - (4.0 * s) as i32, bl + (6.0 * s) as i32, cy - (4.0 * s) as i32, pw, c);
    line(hdc, bl, cy + (4.0 * s) as i32, bl + (6.0 * s) as i32, cy + (4.0 * s) as i32, pw, c);
    // right: socket
    let sl = mid + g / 2;
    round(hdc, r(sl, cy - (10.0 * s) as i32, sl + (22.0 * s) as i32, cy + (10.0 * s) as i32), (5.0 * s) as i32, c);
    round(hdc, r(sl + (3.0 * s) as i32, cy - (6.0 * s) as i32, sl + (6.0 * s) as i32, cy + (6.0 * s) as i32), (1.0 * s) as i32, pal().bg);
    if spark > 0.01 {
        let col = mix(pal().bg, pal().amber, spark);
        let k = (1.0 - spark) * 6.0 * s;
        for (dx, dy) in [(0.0, -1.0), (0.7, -0.7), (-0.7, -0.7), (0.0, 1.0), (0.7, 0.7), (-0.7, 0.7)] {
            let (x, y) = (mid as f32 + dx * (4.0 * s + k), cy as f32 + dy * (4.0 * s + k));
            line(hdc, x as i32, y as i32, (x + dx * 4.0 * s) as i32, (y + dy * 4.0 * s) as i32, pw, col);
        }
    }
}

pub(super) unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let win_dc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    // draw off-screen first, so animating never flickers
    let hdc = CreateCompatibleDC(win_dc);
    let bmp = CreateCompatibleBitmap(win_dc, rc.right, rc.bottom);
    let old_bmp = SelectObject(hdc, bmp as _);

    let shown = SHOWN.lock().unwrap();
    let lk = look(shown.as_ref().is_some_and(|sh| sh.msg.detail.is_some()));
    let s = ANIM.lock().unwrap().scale * lk.k;
    fill(hdc, rc, pal().edge);
    round(hdc, r(1, 1, rc.right - 1, rc.bottom - 1), ((if lk.label { 15.0 } else { 25.0 }) * s) as i32, pal().bg);

    if let Some(sh) = shown.as_ref() {
        content(hdc, rc, s, &lk, sh);
    }
    drop(shown);
    BitBlt(win_dc, 0, 0, rc.right, rc.bottom, hdc, 0, 0, SRCCOPY);
    SelectObject(hdc, old_bmp);
    DeleteObject(bmp as _);
    DeleteDC(hdc);
    EndPaint(hwnd, &ps);
}

/// What every part of the popup is drawn with.
struct Pen {
    hdc: HDC,
    rc: RECT,
    s: f32,
    /// seconds since this content appeared
    t: f32,
    accent: COLORREF,
}

unsafe fn content(hdc: HDC, rc: RECT, s: f32, lk: &Look, sh: &Shown) {
    let t = sh.at.elapsed().as_secs_f32();
    let p = Pen { hdc, rc, s, t, accent: accent_of(sh.msg.kind, t) };
    accent_bar(&p);
    let (text_right, value) = picture(&p, sh);
    texts(&p, lk, &sh.msg, text_right, &value);
}

fn accent_of(kind: Kind, t: f32) -> COLORREF {
    match kind {
        Kind::Dpi => pal().accent,
        Kind::Info => pal().text,
        Kind::Warn => pal().red,
        Kind::Charge => pal().cyan,
        Kind::Uncharge => mix(pal().cyan, pal().muted, ease_out(t / 0.6)),
        Kind::Full => pal().accent,
        Kind::Link(true) => pal().accent,
        Kind::Link(false) => pal().muted,
    }
}

unsafe fn accent_bar(p: &Pen) {
    let &Pen { hdc, rc, s, t, accent } = p;
    // accent bar: grows in from the middle, a soft flash when new content comes in
    let flash = (1.0 - t / 0.3).max(0.0);
    let pad = (20.0 * s) as i32;
    let grow = ease_out(t / 0.35);
    let half = ((rc.bottom as f32 / 2.0 - 18.0 * s) * grow) as i32;
    let bw = ((4.0 + 2.0 * flash) * s) as i32;
    round(hdc, r(pad, rc.bottom / 2 - half, pad + bw, rc.bottom / 2 + half), bw, mix(accent, pal().flash, flash * 0.5));
}

/// The picture on the right: where the text has to end, and the value to show while a number still rolls.
unsafe fn picture(p: &Pen, sh: &Shown) -> (i32, String) {
    let (m, s) = (&sh.msg, p.s);
    let pad = (20.0 * s) as i32;
    let mut value = m.value.clone();
    let left = match (m.kind, m.meter) {
        (Kind::Link(on), _) => link_picture(p, on),
        (_, Meter::Stages(active, count)) if count > 0 => {
            let x0 = stage_dots(p, sh.from_stage, active, count);
            // the number rolls from the previous DPI to the new one
            if let (Some(old), Some(new)) = (sh.from_dpi, dpi_of(&m.value)) {
                if old != new {
                    let k = ease_out(p.t / 0.35);
                    let v = old as f32 + (new as f32 - old as f32) * k;
                    value = format!("{} DPI", ((v / 100.0).round() * 100.0) as u32);
                }
            }
            x0
        }
        (_, Meter::Battery(pct)) => battery_picture(p, m.kind, pct as f32 / 100.0),
        _ => return (p.rc.right - pad, value),
    };
    (left - (14.0 * s) as i32, value)
}

// the pictures return their left edge

unsafe fn link_picture(p: &Pen, on: bool) -> i32 {
    let &Pen { hdc, rc, s, t, .. } = p;
    let (pad, cy) = ((20.0 * s) as i32, rc.bottom / 2);
    let x0 = rc.right - pad - (64.0 * s) as i32;
    if on {
        // halves slide together and snap, then the plug lights up
        let k = ease_back(t / 0.45);
        let col = mix(pal().muted, pal().accent, ((t - 0.35) / 0.25).clamp(0.0, 1.0));
        plug(hdc, x0, cy, s, 18.0 * (1.0 - k), col, 0.0);
    } else {
        // pulled apart, a small spark, then it waits a little apart
        let k = ease_out(t / 0.4);
        let wobble = (t * 3.0).sin().abs() * 2.0 * ((t - 0.4).max(0.0) / 0.6).min(1.0);
        plug(hdc, x0, cy, s, 2.0 + 14.0 * k + wobble, pal().muted, (1.0 - t / 0.45).max(0.0));
    }
    x0
}

unsafe fn stage_dots(p: &Pen, from_stage: Option<u8>, active: u8, count: u8) -> i32 {
    let &Pen { hdc, rc, s, t, accent } = p;
    let (pad, cy) = ((20.0 * s) as i32, rc.bottom / 2);
    let (pw, gap) = ((7.0 * s) as i32, (5.0 * s) as i32);
    let total = count as i32 * pw + (count as i32 - 1) * gap;
    let x0 = rc.right - pad - total;
    for i in 0..count as i32 {
        let c = if (i + 1) < active as i32 { mix(pal().dim, accent, 0.35) } else { pal().dim };
        let x = x0 + i * (pw + gap);
        round(hdc, r(x, cy - pw / 2, x + pw, cy + pw / 2), pw, c);
    }
    // the lit dot slides from the previous stage to the new one, then pops
    let from = from_stage.unwrap_or(active) as f32;
    let k = ease_out(t / 0.28);
    let pos = from + (active as f32 - from) * k;
    let pop = ease_back(((t - 0.2) / 0.25).clamp(0.0, 1.0));
    let size = pw as f32 * (1.0 + 0.55 * pop.min(1.3));
    let cx = x0 as f32 + (pos - 1.0) * (pw + gap) as f32 + pw as f32 / 2.0;
    let hs = (size / 2.0) as i32;
    round(hdc, r(cx as i32 - hs, cy - hs, cx as i32 + hs, cy + hs), size as i32, accent);
    x0
}

unsafe fn battery_picture(p: &Pen, kind: Kind, pct: f32) -> i32 {
    let &Pen { hdc, rc, s, t, accent } = p;
    let (pad, cy) = ((20.0 * s) as i32, rc.bottom / 2);
    let x0 = rc.right - pad - (44.0 * s) as i32;
    match kind {
        Kind::Charge => {
            // fills up from empty to the level, then a shine keeps sweeping; the bolt pulses
            let level = pct * ease_out(t / 0.6);
            let shine = (t > 0.5).then(|| ((t - 0.5) / 1.1).fract());
            let bolt = 0.75 + 0.25 * (t * 5.0).sin();
            battery(hdc, x0, cy, s, level.max(0.06), pal().cyan, pal().muted, shine, bolt);
        }
        Kind::Uncharge => {
            // the charge colour fades to normal and the bolt goes out
            let col = mix(pal().cyan, pal().text, ease_out(t / 0.6));
            battery(hdc, x0, cy, s, pct.max(0.06), col, pal().muted, None, (1.0 - t / 0.5).max(0.0));
        }
        Kind::Full => {
            // full and glowing: the outline breathes in lime
            let glow = 0.5 + 0.5 * (t * 3.2).sin();
            battery(hdc, x0, cy, s, 1.0, pal().accent, mix(pal().muted, pal().accent, glow), None, 0.0);
        }
        Kind::Warn => {
            // low: the little that is left blinks red
            let blink = 0.5 + 0.5 * (t * 6.0).cos();
            battery(hdc, x0, cy, s, pct.max(0.08), mix(pal().dim, pal().red, blink), mix(pal().muted, pal().red, blink * 0.6), None, 0.0);
        }
        _ => battery(hdc, x0, cy, s, pct, accent, pal().muted, None, 0.0),
    }
    x0
}

unsafe fn texts(p: &Pen, lk: &Look, m: &Msg, text_right: i32, value: &str) {
    let &Pen { hdc, rc, s, t, accent } = p;
    let pad = (20.0 * s) as i32;
    // text: label slides in a touch after the bar, value right after it
    SetBkMode(hdc, TRANSPARENT as _);
    let left = pad + (18.0 * s) as i32;
    let small = font(12.5 * s, FW_SEMIBOLD as i32);
    let big = font(if lk.label { 24.0 } else { 20.0 } * s, FW_BOLD as i32);
    let slide = |delay: f32| ((1.0 - ease_out((t - delay) / 0.3)) * 8.0 * s) as i32;
    let fade = |delay: f32, c: COLORREF| mix(pal().bg, c, ease_out((t - delay) / 0.25));
    let flags = DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX | DT_END_ELLIPSIS;
    let old = SelectObject(hdc, small as _);

    // rows (at 100 %): label / value, plus the detail line in the detail style; mini has the value only
    let (value_top, value_bottom) = if !lk.label {
        (0, rc.bottom)
    } else if lk.detail {
        ((28.0 * s) as i32, (60.0 * s) as i32)
    } else {
        ((31.0 * s) as i32, rc.bottom - (9.0 * s) as i32)
    };
    if lk.label {
        SetTextColor(hdc, fade(0.0, pal().muted));
        let label = wide(&m.label.to_uppercase());
        let top = if lk.detail { 11.0 } else { 13.0 };
        let mut r1 = r(left + slide(0.0), (top * s) as i32, text_right, ((top + 20.0) * s) as i32);
        DrawTextW(hdc, label.as_ptr(), -1, &mut r1, flags);
    }

    SelectObject(hdc, big as _);
    SetTextColor(hdc, fade(0.05, pal().text));
    let value = wide(value);
    let mut r2 = r(left + slide(0.05), value_top, text_right, value_bottom);
    DrawTextW(hdc, value.as_ptr(), -1, &mut r2, flags);

    if let (true, Some(d)) = (lk.detail, m.detail.as_deref()) {
        SelectObject(hdc, small as _);
        SetTextColor(hdc, fade(0.12, mix(pal().muted, accent, 0.35)));
        let detail = wide(d);
        let mut r3 = r(left + slide(0.12), (62.0 * s) as i32, text_right, (86.0 * s) as i32);
        DrawTextW(hdc, detail.as_ptr(), -1, &mut r3, flags);
    }

    SelectObject(hdc, old);
    DeleteObject(small as _);
    DeleteObject(big as _);
}
