//! Drawing helpers on top of GDI, also used by the AUTO badge.

use super::*;

pub(super) fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}

pub(super) fn ease_in(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t
}

/// Overshoots a little before settling (for "snapping" things).
pub(super) fn ease_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let c = 1.7;
    1.0 + (c + 1.0) * (t - 1.0).powi(3) + c * (t - 1.0).powi(2)
}

pub(crate) unsafe fn font(px: f32, weight: i32) -> HFONT {
    let face = wide("Segoe UI");
    CreateFontW(
        -(px as i32),
        0,
        0,
        0,
        weight,
        0,
        0,
        0,
        DEFAULT_CHARSET as _,
        OUT_DEFAULT_PRECIS as _,
        CLIP_DEFAULT_PRECIS as _,
        CLEARTYPE_QUALITY as _,
        (DEFAULT_PITCH | FF_DONTCARE) as _,
        face.as_ptr(),
    )
}

pub(crate) unsafe fn text_w(hdc: HDC, f: HFONT, s: &str) -> i32 {
    let old = SelectObject(hdc, f as _);
    let w: Vec<u16> = s.encode_utf16().collect();
    let mut sz = SIZE { cx: 0, cy: 0 };
    GetTextExtentPoint32W(hdc, w.as_ptr(), w.len() as i32, &mut sz);
    SelectObject(hdc, old);
    sz.cx
}

pub(super) unsafe fn fill(hdc: HDC, r: RECT, c: COLORREF) {
    let b = CreateSolidBrush(c);
    FillRect(hdc, &r, b);
    DeleteObject(b as _);
}

pub(crate) unsafe fn round(hdc: HDC, r: RECT, rad: i32, c: COLORREF) {
    if r.right <= r.left || r.bottom <= r.top {
        return;
    }
    let b = CreateSolidBrush(c);
    let p = CreatePen(PS_NULL, 0, 0);
    let ob = SelectObject(hdc, b as _);
    let op = SelectObject(hdc, p as _);
    RoundRect(hdc, r.left, r.top, r.right + 1, r.bottom + 1, rad, rad);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    DeleteObject(b as _);
    DeleteObject(p as _);
}

pub(super) unsafe fn poly(hdc: HDC, pts: &[POINT], c: COLORREF) {
    let b = CreateSolidBrush(c);
    let p = CreatePen(PS_NULL, 0, 0);
    let ob = SelectObject(hdc, b as _);
    let op = SelectObject(hdc, p as _);
    Polygon(hdc, pts.as_ptr(), pts.len() as i32);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    DeleteObject(b as _);
    DeleteObject(p as _);
}

pub(super) unsafe fn line(hdc: HDC, x0: i32, y0: i32, x1: i32, y1: i32, width: i32, c: COLORREF) {
    let p = CreatePen(PS_SOLID, width.max(1), c);
    let op = SelectObject(hdc, p as _);
    MoveToEx(hdc, x0, y0, std::ptr::null_mut());
    LineTo(hdc, x1, y1);
    SelectObject(hdc, op);
    DeleteObject(p as _);
}

/// Mix two colours, k = 0 gives a, 1 gives b.
pub(crate) fn mix(a: COLORREF, b: COLORREF, k: f32) -> COLORREF {
    let k = k.clamp(0.0, 1.0);
    let ch = |c: COLORREF, s: u32| ((c >> s) & 0xff) as f32;
    let m = |s: u32| (ch(a, s) + (ch(b, s) - ch(a, s)) * k).round() as u32;
    m(0) | m(8) << 8 | m(16) << 16
}

pub(super) fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: rr, bottom: b }
}
