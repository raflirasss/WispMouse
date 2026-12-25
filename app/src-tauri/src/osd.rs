//! On-screen popup ("Stage 3 · 1600 DPI", "Mengisi daya 84%", "Mouse terhubung") drawn with plain Win32/GDI:
//! no WebView, created once on its own thread, shown for a moment without taking focus or clicks.
//!
//! - It slides up and fades in, stays, then fades out; a new message while it is up only refreshes it.
//! - The box grows to fit its text, so nothing is cut off.
//! - Each kind has its own little animation on the right: the battery fills up with a moving charge shine,
//!   the stage dot slides to the new stage while the DPI number rolls, the plug halves join or pull apart, ...
//!   The animation timer only runs while the popup is on screen.
//! - Each kind can play its own short sound (see sound.rs).

use std::sync::atomic::{AtomicU32, AtomicU8, Ordering};
use std::sync::Mutex;
use std::sync::OnceLock;
use std::time::Instant;

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    Dpi,
    Info,
    Warn,
    /// charging started
    Charge,
    /// charging stopped (lifted off the dock, charger unplugged)
    Uncharge,
    Full,
    /// dongle / cable plugged in (`true`) or pulled out; silent, Windows plays its own sound
    Link(bool),
}

impl Kind {
    /// Battery alerts stay longer so they are not missed; charging ones long enough to see the animation.
    fn show_ms(self) -> u32 {
        match self {
            Kind::Warn | Kind::Full => 6000,
            Kind::Charge => 2800,
            Kind::Uncharge | Kind::Link(_) => 2200,
            _ => 1800,
        }
    }
}

/// Small picture on the right.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Meter {
    None,
    /// active stage, number of stages
    Stages(u8, u8),
    /// percent
    Battery(u8),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Msg {
    pub kind: Kind,
    pub label: String,
    pub value: String,
    pub meter: Meter,
    /// third line for the "detail" style (filled in by the app when the popup is shown)
    pub detail: Option<String>,
}

impl Msg {
    pub fn new(kind: Kind, label: impl Into<String>, value: impl Into<String>) -> Self {
        Msg { kind, label: label.into(), value: value.into(), meter: Meter::None, detail: None }
    }
    pub fn meter(mut self, m: Meter) -> Self {
        self.meter = m;
        self
    }
    /// "Sample · …" in front of the label (previews from Settings).
    pub fn sample(mut self, word: &str) -> Self {
        self.label = format!("{word} · {}", self.label);
        self
    }
}

// where the popup shows: column (0 left, 1 centre, 2 right) + 3 when at the top; and how long (percent of normal)
static POS: AtomicU8 = AtomicU8::new(1);

/// The six spots Settings offers ("corner" is the old name of bottom right).
pub const POSITIONS: [&str; 6] = ["top-left", "top", "top-right", "bottom-left", "bottom", "bottom-right"];

pub(crate) fn pos_code(pos: &str) -> u8 {
    match pos {
        "bottom-left" => 0,
        "bottom-right" | "corner" => 2,
        "top-left" => 3,
        "top" => 4,
        "top-right" => 5,
        _ => 1,
    }
}
fn at_top() -> bool {
    POS.load(Ordering::Relaxed) >= 3
}
/// Popup column: 0 left, 1 centre, 2 right.
fn column() -> u8 {
    POS.load(Ordering::Relaxed) % 3
}
/// For the AUTO badge, which keeps out of the way: the popup's spot (as `pos_code`) and how wide it can get (at 100 %).
pub fn spot() -> (u8, f32) {
    (POS.load(Ordering::Relaxed), MAX_W * look(true).k)
}
static TIME_PCT: AtomicU32 = AtomicU32::new(100);
/// look: 0 mini, 1 normal, 2 large, 3 detail
static STYLE: AtomicU8 = AtomicU8::new(1);
/// how see-through: percent, 40..=100
static OPACITY: AtomicU32 = AtomicU32::new(96);
/// The app's source for the detail line (stage + polling, time left, how it charges, ...).
static DETAIL: OnceLock<Box<dyn Fn(&Msg) -> Option<String> + Send + Sync>> = OnceLock::new();

pub fn set_detail_source(f: impl Fn(&Msg) -> Option<String> + Send + Sync + 'static) {
    let _ = DETAIL.set(Box::new(f));
}

/// Layout of one style: content scale, height (both at 100 %), and which lines show.
#[derive(Clone, Copy)]
struct Look {
    k: f32,
    h: f32,
    label: bool,
    detail: bool,
}

fn look(has_detail: bool) -> Look {
    match STYLE.load(Ordering::Relaxed) {
        0 => Look { k: 0.8, h: 52.0, label: false, detail: false },
        2 => Look { k: 1.3, h: H * 1.3, label: true, detail: false },
        3 if has_detail => Look { k: 1.0, h: 100.0, label: true, detail: true },
        _ => Look { k: 1.0, h: H, label: true, detail: false },
    }
}

fn alpha() -> f32 {
    255.0 * OPACITY.load(Ordering::Relaxed).clamp(40, 100) as f32 / 100.0
}
/// Position changed: the next popup is placed afresh even if one is still up.
static MOVED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Position, duration, style and opacity from Settings.
pub fn configure(pos: &str, time: &str, style: &str, opacity: u8) {
    POS.store(pos_code(pos), Ordering::Relaxed);
    TIME_PCT.store(match time { "short" => 60, "long" => 180, _ => 100 }, Ordering::Relaxed);
    STYLE.store(match style { "mini" => 0, "large" => 2, "detail" => 3, _ => 1 }, Ordering::Relaxed);
    OPACITY.store((opacity as u32).clamp(40, 100), Ordering::Relaxed);
    MOVED.store(true, Ordering::Relaxed);
    crate::indicator::popup_moved();
}

const WM_OSD_SHOW: u32 = WM_APP + 1;
const HOLD_TIMER: usize = 1;
const ANIM_TIMER: usize = 2;
const IN_MS: f32 = 220.0;
const OUT_MS: f32 = 240.0;
const RISE: f32 = 18.0; // px the popup travels while it appears/disappears (at 100 % scale)
const MIN_W: f32 = 300.0;
const MAX_W: f32 = 560.0;
const H: f32 = 76.0;
/// From the screen edge to a popup in a corner.
pub const EDGE: f32 = 24.0;

#[derive(Clone, Copy, PartialEq)]
enum Phase {
    Hidden,
    In,
    Hold,
    Out,
}

/// What is on screen and since when (the content animations run from `at`).
struct Shown {
    msg: Msg,
    at: Instant,
    /// stage and DPI shown before this one, so the dot can slide and the number roll from there
    from_stage: Option<u8>,
    from_dpi: Option<u32>,
}

struct Anim {
    phase: Phase,
    since: Option<Instant>,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    scale: f32,
}

static PENDING: Mutex<Option<Msg>> = Mutex::new(None);
static SHOWN: Mutex<Option<Shown>> = Mutex::new(None);
static LAST_DPI: Mutex<Option<(u8, u32)>> = Mutex::new(None);
static ANIM: Mutex<Anim> = Mutex::new(Anim { phase: Phase::Hidden, since: None, x: 0, y: 0, w: 0, h: 0, scale: 1.0 });
static WINDOW: OnceLock<usize> = OnceLock::new();

pub fn start() {
    let _ = std::thread::Builder::new().name("osd".into()).spawn(|| unsafe { run() });
}

pub fn show(mut msg: Msg) {
    if BUILT_IN.load(std::sync::atomic::Ordering::Relaxed) {
        set_look(None); // Windows may have changed between light and dark
    }
    crate::sound::play_for(&msg);
    if STYLE.load(Ordering::Relaxed) == 3 && msg.detail.is_none() {
        msg.detail = DETAIL.get().and_then(|f| f(&msg));
    }
    *PENDING.lock().unwrap() = Some(msg);
    if let Some(&h) = WINDOW.get() {
        unsafe {
            PostMessageW(h as HWND, WM_OSD_SHOW, 0, 0);
        }
    }
}

pub(crate) fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

unsafe fn run() {
    let hinst = GetModuleHandleW(std::ptr::null());
    let class = wide("WispmouseOsd");
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: std::ptr::null_mut(),
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class.as_ptr(),
    };
    RegisterClassW(&wc);
    let hwnd = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT,
        class.as_ptr(),
        class.as_ptr(),
        WS_POPUP,
        0,
        0,
        10,
        10,
        std::ptr::null_mut(),
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if hwnd.is_null() {
        return;
    }
    SetLayeredWindowAttributes(hwnd, 0, 0, LWA_ALPHA);
    let _ = WINDOW.set(hwnd as usize);
    if PENDING.lock().unwrap().is_some() {
        PostMessageW(hwnd, WM_OSD_SHOW, 0, 0);
    }
    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

fn ease_out(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    1.0 - (1.0 - t).powi(3)
}
fn ease_in(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t
}
/// Overshoots a little before settling (for "snapping" things).
fn ease_back(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    let c = 1.7;
    1.0 + (c + 1.0) * (t - 1.0).powi(3) + c * (t - 1.0).powi(2)
}

/// Put the window where the animation says: alpha and the vertical offset.
unsafe fn frame(hwnd: HWND, a: &Anim, alpha: f32, offset: f32) {
    SetLayeredWindowAttributes(hwnd, 0, alpha.clamp(0.0, 255.0) as u8, LWA_ALPHA);
    let dir = if at_top() { -1.0 } else { 1.0 }; // at the top it drops in from above
    let dy = (offset * dir * a.scale) as i32;
    SetWindowPos(hwnd, HWND_TOPMOST, a.x, a.y + dy, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_OSD_SHOW => {
            if let Some(m) = PENDING.lock().unwrap().take() {
                let ms = m.kind.show_ms() * TIME_PCT.load(Ordering::Relaxed) / 100;
                // where the DPI animation starts from: the last DPI popup (even if it was a while ago)
                let (mut from_stage, mut from_dpi) = (None, None);
                if let (Kind::Dpi, Meter::Stages(stage, _)) = (m.kind, m.meter) {
                    let mut last = LAST_DPI.lock().unwrap();
                    if let Some((s, d)) = *last {
                        from_stage = Some(s);
                        from_dpi = Some(d);
                    }
                    *last = Some((stage, dpi_of(&m.value).unwrap_or(0)));
                }
                let mut a = ANIM.lock().unwrap();
                let was_hidden = a.phase == Phase::Hidden || MOVED.swap(false, Ordering::Relaxed);
                place(hwnd, &mut a, &m, was_hidden);
                *SHOWN.lock().unwrap() = Some(Shown { msg: m, at: Instant::now(), from_stage, from_dpi });
                // already up (and not moved): the new content animates in place, and it stays up longer.
                // Otherwise (hidden, fading out, or just moved to a new spot): enter again
                if was_hidden || matches!(a.phase, Phase::Out | Phase::Hidden) {
                    if was_hidden {
                        frame(hwnd, &a, 0.0, RISE);
                        ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    }
                    a.phase = Phase::In;
                    a.since = Some(Instant::now());
                }
                SetTimer(hwnd, ANIM_TIMER, 16, None);
                InvalidateRect(hwnd, std::ptr::null(), 0);
                SetTimer(hwnd, HOLD_TIMER, ms, None);
            }
            0
        }
        WM_TIMER if wp == HOLD_TIMER => {
            KillTimer(hwnd, HOLD_TIMER);
            let mut a = ANIM.lock().unwrap();
            a.phase = Phase::Out;
            a.since = Some(Instant::now());
            0
        }
        WM_TIMER if wp == ANIM_TIMER => {
            let mut a = ANIM.lock().unwrap();
            let t = a.since.map(|s| s.elapsed().as_secs_f32() * 1000.0).unwrap_or(0.0);
            match a.phase {
                Phase::In => {
                    let k = ease_out(t / IN_MS);
                    frame(hwnd, &a, alpha() * k, RISE * (1.0 - k));
                    if t >= IN_MS {
                        a.phase = Phase::Hold;
                    }
                }
                Phase::Out => {
                    let k = ease_in(t / OUT_MS);
                    frame(hwnd, &a, alpha() * (1.0 - k), RISE * 0.5 * k);
                    if t >= OUT_MS {
                        a.phase = Phase::Hidden;
                        ShowWindow(hwnd, SW_HIDE);
                        KillTimer(hwnd, ANIM_TIMER);
                    }
                }
                _ => {}
            }
            if a.phase != Phase::Hidden {
                // the content animations (charging shine, rolling number, ...) draw every frame
                InvalidateRect(hwnd, std::ptr::null(), 0);
            }
            0
        }
        WM_PAINT => {
            paint(hwnd);
            0
        }
        WM_ERASEBKGND => 1,
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Width in pixels of the monitor under the cursor.
pub fn screen_width() -> i32 {
    unsafe {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        mi.rcMonitor.right - mi.rcMonitor.left
    }
}

/// How far the mouse moves (cm) to take the cursor across a screen `px` wide, as "3" / "1,5" (comma in Indonesian):
/// one decimal below 10 cm, whole numbers above. Assumes Windows pointer speed in the middle, no acceleration.
pub fn cm_across(dpi: u32, px: i32, comma: bool) -> String {
    let cm = px as f32 / dpi.max(1) as f32 * 2.54;
    let s = if cm < 10.0 { format!("{:.1}", cm) } else { format!("{:.0}", cm) };
    let s = s.strip_suffix(".0").unwrap_or(&s).to_string();
    if comma { s.replace('.', ",") } else { s }
}

/// "1600 DPI" -> 1600
fn dpi_of(value: &str) -> Option<u32> {
    value.strip_suffix(" DPI")?.trim().parse().ok()
}

// ---------------------------------------------------------------- size and place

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

/// Width (at 100 %) of the picture on the right, plus the gap before it.
fn meter_w(m: &Msg) -> f32 {
    match (m.kind, m.meter) {
        (Kind::Link(_), _) => 64.0 + 14.0,
        (_, Meter::Stages(_, n)) => n as f32 * 12.0 - 5.0 + 14.0,
        (_, Meter::Battery(_)) => 44.0 + 14.0,
        _ => 0.0,
    }
}

/// Size the popup for this message and put it bottom-centre of the monitor under the cursor, above the taskbar.
/// While it is already up it keeps its monitor and only grows/shrinks around its centre.
unsafe fn place(hwnd: HWND, a: &mut Anim, m: &Msg, fresh: bool) {
    let mut work = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    if fresh {
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
        let mut mi: MONITORINFO = std::mem::zeroed();
        mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        GetMonitorInfoW(mon, &mut mi);
        let (mut dx, mut dy) = (96u32, 96u32);
        GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
        a.scale = dx as f32 / 96.0;
        work = mi.rcWork;
    }
    let lk = look(m.detail.is_some());
    let s = a.scale * lk.k;
    // text widths decide the box width
    let dc = CreateCompatibleDC(std::ptr::null_mut());
    let small = font(12.5 * s, FW_SEMIBOLD as i32);
    let big = font(if lk.label { 24.0 } else { 20.0 } * s, FW_BOLD as i32);
    let mut tw = text_w(dc, big, &m.value);
    if lk.label {
        tw = tw.max(text_w(dc, small, &m.label.to_uppercase()));
    }
    if let (true, Some(d)) = (lk.detail, m.detail.as_deref()) {
        tw = tw.max(text_w(dc, small, d));
    }
    let tw = tw as f32 / s;
    DeleteObject(small as _);
    DeleteObject(big as _);
    DeleteDC(dc);
    let wanted = 20.0 + 4.0 + 14.0 + tw + 6.0 + meter_w(m) + 20.0;
    let (min_w, max_w) = if lk.label { (MIN_W, MAX_W) } else { (150.0, MAX_W) };
    let w = (wanted.clamp(min_w, max_w) * s) as i32;
    let h = (lk.h * a.scale) as i32;
    if !fresh && h != a.h {
        // another style or a detail line came or went while up: keep the bottom (top when it drops from above)
        if !at_top() {
            a.y += a.h - h;
        }
    }
    if fresh {
        // centre spots sit a bit further from the edge than the corners
        let edge = (EDGE * a.scale) as i32;
        let gap = if column() == 1 { (56.0 * a.scale) as i32 } else { edge };
        a.x = match column() {
            0 => work.left + edge,
            2 => work.right - w - edge,
            _ => (work.left + work.right) / 2 - w / 2,
        };
        a.y = if at_top() { work.top + gap } else { work.bottom - h - gap };
    } else if w != a.w {
        // it grows away from the screen edge it is pinned to
        match column() {
            0 => {}
            2 => a.x += a.w - w,
            _ => a.x += (a.w - w) / 2,
        }
    } else if h == a.h {
        return;
    }
    a.w = w;
    a.h = h;
    SetWindowPos(hwnd, HWND_TOPMOST, a.x, a.y, w, h, SWP_NOACTIVATE | SWP_NOMOVE);
    SetWindowPos(hwnd, HWND_TOPMOST, a.x, a.y, 0, 0, SWP_NOACTIVATE | SWP_NOSIZE);
    let r = ((if lk.label { 16.0 } else { 26.0 }) * s) as i32; // mini is a pill
    SetWindowRgn(hwnd, CreateRoundRectRgn(0, 0, w + 1, h + 1, r, r), 1);
}

// ---------------------------------------------------------------- drawing helpers

unsafe fn fill(hdc: HDC, r: RECT, c: COLORREF) {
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

unsafe fn poly(hdc: HDC, pts: &[POINT], c: COLORREF) {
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

unsafe fn line(hdc: HDC, x0: i32, y0: i32, x1: i32, y1: i32, width: i32, c: COLORREF) {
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

fn r(l: i32, t: i32, rr: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: rr, bottom: b }
}

/// The popup's colours as `#rrggbb` strings, sent by the window (`set_osd_look`) already resolved for the theme and
/// mode in use. Without one the popup has the built-in look.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct OsdLook {
    pub bg: String,
    pub edge: String,
    pub dim: String,
    pub muted: String,
    pub text: String,
    pub accent: String,
    pub red: String,
    pub cyan: String,
    pub amber: String,
    pub light: bool,
}

/// Colours in use, as GDI values.
#[derive(Clone, Copy)]
pub(crate) struct Pal {
    pub(crate) bg: COLORREF,
    pub(crate) edge: COLORREF,
    pub(crate) dim: COLORREF,
    pub(crate) muted: COLORREF,
    pub(crate) text: COLORREF,
    /// the shine on a battery and the bolt
    white: COLORREF,
    /// what a flash mixes towards: lighter in the dark look, darker (the text colour) in the light one
    flash: COLORREF,
    pub(crate) accent: COLORREF,
    red: COLORREF,
    cyan: COLORREF,
    amber: COLORREF,
}

const WHITE: COLORREF = rgb(255, 255, 255);

/// The "wispmouse" theme (theme-wispmouse.css), for popups shown before the window ever sent its own look.
const DARK: Pal = Pal {
    bg: rgb(0x1a, 0x1d, 0x22),
    edge: rgb(0x43, 0x49, 0x52),
    dim: rgb(0x87, 0x8e, 0x99),
    muted: rgb(0xa4, 0xab, 0xb5),
    text: rgb(0xe9, 0xec, 0xf0),
    white: WHITE,
    flash: WHITE,
    accent: rgb(0x7c, 0xc0, 0xff),
    red: rgb(0xf2, 0x8b, 0x82),
    cyan: rgb(0x7c, 0xc0, 0xff),
    amber: rgb(0xf2, 0xc1, 0x4e),
};

const LIGHT: Pal = Pal {
    bg: rgb(0xf4, 0xf8, 0xfb),
    edge: rgb(0x7f, 0x88, 0x92),
    dim: rgb(0x56, 0x67, 0x7c),
    muted: rgb(0x3f, 0x50, 0x67),
    text: rgb(0x1b, 0x27, 0x33),
    white: WHITE,
    flash: rgb(0x1b, 0x27, 0x33),
    accent: rgb(0x1f, 0x4e, 0x7d),
    red: rgb(0xa8, 0x32, 0x2d),
    cyan: rgb(0x1f, 0x5f, 0xa8),
    amber: rgb(0x8a, 0x5a, 0x00),
};

fn built_in(light: bool) -> Pal {
    if light { LIGHT } else { DARK }
}

/// Windows' app mode (Settings > Personalisation > Colours); light when it was never chosen, like Windows itself.
fn windows_light() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name) = (wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), wide("AppsUseLightTheme"));
    let (mut v, mut len) = (1u32, 4u32);
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), &mut v as *mut u32 as _, &mut len) };
    r != 0 || v != 0
}

/// No look from the window yet: each popup takes the built-in one for the Windows mode of that moment.
static BUILT_IN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

static PAL: Mutex<Pal> = Mutex::new(DARK);

pub(crate) fn pal() -> Pal {
    *PAL.lock().unwrap_or_else(|e| e.into_inner())
}

fn hex(s: &str) -> Option<COLORREF> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some(rgb(b(0)?, b(2)?, b(4)?))
}

/// `Err` names the colour that is not `#rrggbb`.
pub fn check_look(l: &OsdLook) -> Result<(), String> {
    for (n, v) in [("bg", &l.bg), ("edge", &l.edge), ("dim", &l.dim), ("muted", &l.muted), ("text", &l.text), ("accent", &l.accent), ("red", &l.red), ("cyan", &l.cyan), ("amber", &l.amber)] {
        hex(v).ok_or_else(|| format!("warna {n} harus #rrggbb"))?;
    }
    Ok(())
}

/// Draws the next popups with this look (`None` = the built-in one). A colour that does not parse is the built-in one.
pub fn set_look(look: Option<&OsdLook>) {
    let p = match look {
        None => built_in(windows_light()),
        Some(l) => {
            let c = |v: &str, d: COLORREF| hex(v).unwrap_or(d);
            let d = built_in(l.light);
            let text = c(&l.text, d.text);
            Pal {
                bg: c(&l.bg, d.bg),
                edge: c(&l.edge, d.edge),
                dim: c(&l.dim, d.dim),
                muted: c(&l.muted, d.muted),
                text,
                white: WHITE,
                flash: if l.light { text } else { WHITE },
                accent: c(&l.accent, d.accent),
                red: c(&l.red, d.red),
                cyan: c(&l.cyan, d.cyan),
                amber: c(&l.amber, d.amber),
            }
        }
    };
    BUILT_IN.store(look.is_none(), std::sync::atomic::Ordering::Relaxed);
    *PAL.lock().unwrap_or_else(|e| e.into_inner()) = p;
}

// ---------------------------------------------------------------- pictures

/// Battery with everything the battery popups need: how full (0..1), fill colour, outline colour,
/// a moving shine (charging), and a bolt (0..1 visible).
#[allow(clippy::too_many_arguments)]
unsafe fn battery(hdc: HDC, x0: i32, cy: i32, s: f32, level: f32, fill_c: COLORREF, outline: COLORREF, shine: Option<f32>, bolt: f32) {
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
unsafe fn plug(hdc: HDC, x0: i32, cy: i32, s: f32, gap: f32, c: COLORREF, spark: f32) {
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

// ---------------------------------------------------------------- paint

unsafe fn paint(hwnd: HWND) {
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
        let m = &sh.msg;
        let t = sh.at.elapsed().as_secs_f32(); // seconds since this content appeared
        let pct = match m.meter {
            Meter::Battery(p) => p as f32 / 100.0,
            _ => 0.0,
        };
        let accent = match m.kind {
            Kind::Dpi => pal().accent,
            Kind::Info => pal().text,
            Kind::Warn => pal().red,
            Kind::Charge => pal().cyan,
            Kind::Uncharge => mix(pal().cyan, pal().muted, ease_out(t / 0.6)),
            Kind::Full => pal().accent,
            Kind::Link(true) => pal().accent,
            Kind::Link(false) => pal().muted,
        };
        // accent bar: grows in from the middle, a soft flash when new content comes in
        let flash = (1.0 - t / 0.3).max(0.0);
        let pad = (20.0 * s) as i32;
        let grow = ease_out(t / 0.35);
        let half = ((rc.bottom as f32 / 2.0 - 18.0 * s) * grow) as i32;
        let bw = ((4.0 + 2.0 * flash) * s) as i32;
        round(hdc, r(pad, rc.bottom / 2 - half, pad + bw, rc.bottom / 2 + half), bw, mix(accent, pal().flash, flash * 0.5));

        // picture on the right
        let cy = rc.bottom / 2;
        let mut text_right = rc.right - pad;
        let mut value_text = m.value.clone();
        match (m.kind, m.meter) {
            (Kind::Link(on), _) => {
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
                text_right = x0 - (14.0 * s) as i32;
            }
            (_, Meter::Stages(active, count)) if count > 0 => {
                let (pw, gap) = ((7.0 * s) as i32, (5.0 * s) as i32);
                let total = count as i32 * pw + (count as i32 - 1) * gap;
                let x0 = rc.right - pad - total;
                for i in 0..count as i32 {
                    let c = if (i + 1) < active as i32 { mix(pal().dim, accent, 0.35) } else { pal().dim };
                    let x = x0 + i * (pw + gap);
                    round(hdc, r(x, cy - pw / 2, x + pw, cy + pw / 2), pw, c);
                }
                // the lit dot slides from the previous stage to the new one, then pops
                let from = sh.from_stage.unwrap_or(active) as f32;
                let k = ease_out(t / 0.28);
                let pos = from + (active as f32 - from) * k;
                let pop = ease_back(((t - 0.2) / 0.25).clamp(0.0, 1.0));
                let size = pw as f32 * (1.0 + 0.55 * pop.min(1.3));
                let cx = x0 as f32 + (pos - 1.0) * (pw + gap) as f32 + pw as f32 / 2.0;
                let hs = (size / 2.0) as i32;
                round(hdc, r(cx as i32 - hs, cy - hs, cx as i32 + hs, cy + hs), size as i32, accent);
                text_right = x0 - (14.0 * s) as i32;
                // the number rolls from the previous DPI to the new one
                if let (Some(old), Some(new)) = (sh.from_dpi, dpi_of(&m.value)) {
                    if old != new {
                        let k = ease_out(t / 0.35);
                        let v = old as f32 + (new as f32 - old as f32) * k;
                        value_text = format!("{} DPI", ((v / 100.0).round() * 100.0) as u32);
                    }
                }
            }
            (_, Meter::Battery(_)) => {
                let x0 = rc.right - pad - (44.0 * s) as i32;
                match m.kind {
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
                text_right = x0 - (14.0 * s) as i32;
            }
            _ => {}
        }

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
        let value = wide(&value_text);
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
    drop(shown);
    BitBlt(win_dc, 0, 0, rc.right, rc.bottom, hdc, 0, 0, SRCCOPY);
    SelectObject(hdc, old_bmp);
    DeleteObject(bmp as _);
    DeleteDC(hdc);
    EndPaint(hwnd, &ps);
}

#[cfg(test)]
mod tests {
    fn look(bg: &str, light: bool) -> OsdLook {
        let c = |v: &str| v.to_string();
        OsdLook { bg: c(bg), edge: c("#e5e5e0"), dim: c("#d4d4cf"), muted: c("#6b6b66"), text: c("#1c1c1a"), accent: c("#65a30d"), red: c("#dc2626"), cyan: c("#0284c7"), amber: c("#d97706"), light }
    }

    /// The window's theme colours reach the popup, a bad colour is refused, and no look means the built-in one.
    #[test]
    fn popup_takes_the_window_look() {
        assert_eq!(hex("#ffffff"), Some(rgb(255, 255, 255)));
        assert_eq!(hex("#65a30d"), Some(rgb(0x65, 0xa3, 0x0d)));
        assert!(hex("65a30d").is_none() && hex("#65a30").is_none() && hex("#65a30z").is_none() && hex("#é5a30d").is_none());
        assert!(check_look(&look("#ffffff", true)).is_ok());
        assert!(check_look(&look("white", true)).unwrap_err().contains("bg"));
        set_look(Some(&look("#ffffff", true)));
        let p = pal();
        assert_eq!((p.bg, p.accent, p.flash), (rgb(255, 255, 255), rgb(0x65, 0xa3, 0x0d), rgb(0x1c, 0x1c, 0x1a)));
        set_look(Some(&look("#101010", false)));
        assert_eq!(pal().flash, rgb(255, 255, 255));
        set_look(None);
        assert_eq!(pal().bg, built_in(windows_light()).bg);
        let (l, d) = (built_in(true), built_in(false));
        assert_eq!((l.bg, l.accent, l.flash), (rgb(0xf4, 0xf8, 0xfb), rgb(0x1f, 0x4e, 0x7d), l.text));
        assert_eq!((d.bg, d.accent, d.flash), (rgb(0x1a, 0x1d, 0x22), rgb(0x7c, 0xc0, 0xff), WHITE));
    }

    use super::*;

    /// Shows every popup kind on the real screen (with sounds), without the app or the mouse:
    /// `cargo test demo_popups -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn demo_popups() {
        start();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let pause = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        let demo = [
            (Msg::new(Kind::Link(true), "Mouse terhubung", "2.4 GHz"), 2600),
            (Msg::new(Kind::Dpi, "Stage 3", "1600 DPI").meter(Meter::Stages(3, 6)), 1200),
            (Msg::new(Kind::Dpi, "Stage 4", "3200 DPI").meter(Meter::Stages(4, 6)), 1200),
            (Msg::new(Kind::Dpi, "Stage 2", "800 DPI").meter(Meter::Stages(2, 6)), 2400),
            (Msg::new(Kind::Charge, "Mengisi daya", "84%").meter(Meter::Battery(84)), 3400),
            (Msg::new(Kind::Uncharge, "Berhenti mengisi", "84%").meter(Meter::Battery(84)), 2800),
            (Msg::new(Kind::Full, "Baterai penuh · kabel boleh dicabut", "100%").meter(Meter::Battery(100)), 4000),
            (Msg::new(Kind::Warn, "Baterai lemah · segera isi daya", "20%").meter(Meter::Battery(20)), 4000),
            (Msg::new(Kind::Info, "Polling rate", "500 Hz"), 2400),
            (Msg::new(Kind::Link(false), "Mouse terputus", "dongle atau kabel dicabut"), 3000),
        ];
        for (m, ms) in demo {
            show(m);
            pause(ms);
        }
        pause(800);
    }

    /// Shows each popup style on the real screen and lets a script photograph it (see the session notes):
    /// `OSD_SHOTDIR=<dir> cargo test demo_styles -- --ignored`
    #[test]
    #[ignore]
    fn demo_styles() {
        let dir = std::path::PathBuf::from(std::env::var("OSD_SHOTDIR").expect("OSD_SHOTDIR"));
        set_detail_source(|m| match m.kind {
            Kind::Dpi => Some(format!("Stage 3/6 · 1000 Hz · ±{} cm = 1 screen width", cm_across(1600, screen_width(), false))),
            Kind::Warn => Some("± 3 h left".into()),
            _ => None,
        });
        start();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let shots = [
            ("mini", 96, Msg::new(Kind::Dpi, "Stage 3", "1600 DPI").meter(Meter::Stages(3, 6))),
            ("normal", 96, Msg::new(Kind::Dpi, "Stage 3", "1600 DPI").meter(Meter::Stages(3, 6))),
            ("large", 96, Msg::new(Kind::Dpi, "Stage 3", "1600 DPI").meter(Meter::Stages(3, 6))),
            ("detail", 96, Msg::new(Kind::Dpi, "Stage 3", "1600 DPI").meter(Meter::Stages(3, 6))),
            ("detail", 96, Msg::new(Kind::Warn, "Low battery · charge soon", "20%").meter(Meter::Battery(20))),
            ("mini", 96, Msg::new(Kind::Warn, "Low battery · charge soon", "20%").meter(Meter::Battery(20))),
            ("normal", 55, Msg::new(Kind::Dpi, "Stage 3", "1600 DPI").meter(Meter::Stages(3, 6))),
        ];
        for (i, (style, op, m)) in shots.into_iter().enumerate() {
            configure("bottom", "long", style, op);
            show(m);
            std::thread::sleep(std::time::Duration::from_millis(900));
            let a = ANIM.lock().unwrap();
            std::fs::write(dir.join(format!("{i}.ready")), format!("{} {} {} {}", a.x, a.y, a.w, a.h)).unwrap();
            drop(a);
            for _ in 0..100 {
                if dir.join(format!("{i}.done")).exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }

    /// Shows the popup at each of the six spots and lets a script note where it landed:
    /// `OSD_SHOTDIR=<dir> cargo test demo_positions -- --ignored`
    #[test]
    #[ignore]
    fn demo_positions() {
        let dir = std::path::PathBuf::from(std::env::var("OSD_SHOTDIR").expect("OSD_SHOTDIR"));
        start();
        std::thread::sleep(std::time::Duration::from_millis(400));
        for (i, pos) in POSITIONS.iter().enumerate() {
            configure(pos, "long", "normal", 96);
            show(Msg::new(Kind::Dpi, *pos, "1600 DPI").meter(Meter::Stages(3, 6)));
            std::thread::sleep(std::time::Duration::from_millis(900));
            let a = ANIM.lock().unwrap();
            std::fs::write(dir.join(format!("{i}.ready")), format!("{} {} {} {}", a.x, a.y, a.w, a.h)).unwrap();
            drop(a);
            for _ in 0..100 {
                if dir.join(format!("{i}.done")).exists() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }

    #[test]
    fn cm_across_the_screen() {
        assert_eq!(cm_across(1600, 1920, false), "3");
        assert_eq!(cm_across(3200, 1920, true), "1,5");
        assert_eq!(cm_across(800, 1920, false), "6.1");
        assert_eq!(cm_across(400, 1920, false), "12");
    }

    #[test]
    fn reads_dpi_back() {
        assert_eq!(dpi_of("1600 DPI"), Some(1600));
        assert_eq!(dpi_of("500 Hz"), None);
    }

    #[test]
    fn easing_ends_where_it_should() {
        for f in [ease_out, ease_in, ease_back] {
            assert!(f(0.0).abs() < 1e-4 && (f(1.0) - 1.0).abs() < 1e-4);
        }
    }
}
