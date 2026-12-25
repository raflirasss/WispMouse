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

mod draw;
mod look;
mod paint;
#[cfg(test)]
mod tests;

pub(crate) use draw::*;
pub use look::*;
use paint::paint;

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

/// Put the window where the animation says: alpha and the vertical offset.
unsafe fn frame(hwnd: HWND, a: &Anim, alpha: f32, offset: f32) {
    SetLayeredWindowAttributes(hwnd, 0, alpha.clamp(0.0, 255.0) as u8, LWA_ALPHA);
    let dir = if at_top() { -1.0 } else { 1.0 }; // at the top it drops in from above
    let dy = (offset * dir * a.scale) as i32;
    SetWindowPos(hwnd, HWND_TOPMOST, a.x, a.y + dy, 0, 0, SWP_NOSIZE | SWP_NOACTIVATE);
}

/// A new message: on the screen now, or in place of the one that is up.
unsafe fn bring_up(hwnd: HWND, m: Msg) {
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

/// One step of coming in or going out.
unsafe fn animate(hwnd: HWND) {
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
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_OSD_SHOW => {
            if let Some(m) = PENDING.lock().unwrap().take() {
                bring_up(hwnd, m);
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
            animate(hwnd);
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

/// Width (at 100 %) of the picture on the right, plus the gap before it.
fn meter_w(m: &Msg) -> f32 {
    match (m.kind, m.meter) {
        (Kind::Link(_), _) => 64.0 + 14.0,
        (_, Meter::Stages(_, n)) => n as f32 * 12.0 - 5.0 + 14.0,
        (_, Meter::Battery(_)) => 44.0 + 14.0,
        _ => 0.0,
    }
}

/// Width of the box in pixels; the text widths decide it.
unsafe fn box_width(m: &Msg, lk: &Look, s: f32) -> i32 {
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
    (wanted.clamp(min_w, max_w) * s) as i32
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
    let w = box_width(m, &lk, s);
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
