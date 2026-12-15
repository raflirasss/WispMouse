//! Autoclicker indicator: a small "● AUTO" badge in a top corner of the screen (the side away from the popup) while the software
//! autoclicker runs, so it is never forgotten. Plain Win32/GDI (no WebView), always on top, ignores the mouse
//! (clicks go through), never takes focus. The window and its thread are created on first use; the pulse timer only
//! runs while the badge is shown.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Instant;

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_SET: u32 = WM_APP + 1;
const WM_PLACE: u32 = WM_APP + 12;
const PULSE: usize = 1;

static WANT: AtomicBool = AtomicBool::new(false);
static RUNNING: AtomicBool = AtomicBool::new(false);
static ENABLED: AtomicBool = AtomicBool::new(true);

/// The software autoclicker started / stopped.
pub fn set_running(on: bool) {
    RUNNING.store(on, Ordering::Relaxed);
    set(on && ENABLED.load(Ordering::Relaxed));
}

/// The badge switched on / off in Settings (takes effect right away if the autoclicker is running).
pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
    set(on && RUNNING.load(Ordering::Relaxed));
}
static WINDOW: OnceLock<usize> = OnceLock::new();
static SINCE: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);
static SCALE: std::sync::Mutex<f32> = std::sync::Mutex::new(1.0);

/// Show (`true`) or hide the badge.
fn set(on: bool) {
    WANT.store(on, Ordering::Relaxed);
    if WINDOW.get().is_none() {
        if !on {
            return; // nothing to hide yet
        }
        let _ = std::thread::Builder::new().name("ac-indicator".into()).spawn(|| unsafe { run() });
        return; // the new window shows itself
    }
    if let Some(&h) = WINDOW.get() {
        unsafe {
            PostMessageW(h as HWND, WM_SET, 0, 0);
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const fn rgb(r: u8, g: u8, b: u8) -> COLORREF {
    r as u32 | (g as u32) << 8 | (b as u32) << 16
}

unsafe fn run() {
    let hinst = GetModuleHandleW(std::ptr::null());
    let class = wide("WispmouseAcBadge");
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
    SetLayeredWindowAttributes(hwnd, 0, 235, LWA_ALPHA);
    let _ = WINDOW.set(hwnd as usize);
    PostMessageW(hwnd, WM_SET, 0, 0);
    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

/// The popup position changed: if the badge is up, move it to the other side now.
pub fn popup_moved() {
    if let Some(&h) = WINDOW.get() {
        unsafe {
            PostMessageW(h as HWND, WM_PLACE, 0, 0);
        }
    }
}

/// Top corner of the monitor the cursor is on, just inside the work area: top-right, or top-left when the
/// popup sits on the right, so the two never overlap.
unsafe fn place(hwnd: HWND) {
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let mon = MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(mon, &mut mi);
    let (mut dx, mut dy) = (96u32, 96u32);
    GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
    let s = dx as f32 / 96.0;
    *SCALE.lock().unwrap() = s;
    let (w, h) = ((72.0 * s) as i32, (26.0 * s) as i32);
    let m = (12.0 * s) as i32;
    let x = if crate::osd::column() == 2 { mi.rcWork.left + m } else { mi.rcWork.right - w - m };
    let y = mi.rcWork.top + m;
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
    SetWindowRgn(hwnd, CreateRoundRectRgn(0, 0, w + 1, h + 1, h, h), 1);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SET => {
            if WANT.load(Ordering::Relaxed) {
                if IsWindowVisible(hwnd) == 0 {
                    place(hwnd);
                    *SINCE.lock().unwrap() = Some(Instant::now());
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
                SetWindowPos(hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                SetTimer(hwnd, PULSE, 33, None);
            } else {
                KillTimer(hwnd, PULSE);
                ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        WM_PLACE => {
            if IsWindowVisible(hwnd) != 0 {
                place(hwnd);
            }
            0
        }
        WM_TIMER => {
            InvalidateRect(hwnd, std::ptr::null(), 0);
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

fn mix(a: COLORREF, b: COLORREF, k: f32) -> COLORREF {
    let k = k.clamp(0.0, 1.0);
    let ch = |c: COLORREF, s: u32| ((c >> s) & 0xff) as f32;
    let m = |s: u32| (ch(a, s) + (ch(b, s) - ch(a, s)) * k).round() as u32;
    m(0) | m(8) << 8 | m(16) << 16
}

unsafe fn ellipse(hdc: HDC, cx: i32, cy: i32, r: i32, c: COLORREF) {
    let b = CreateSolidBrush(c);
    let p = CreatePen(PS_NULL, 0, 0);
    let ob = SelectObject(hdc, b as _);
    let op = SelectObject(hdc, p as _);
    Ellipse(hdc, cx - r, cy - r, cx + r + 1, cy + r + 1);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    DeleteObject(b as _);
    DeleteObject(p as _);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let win_dc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let hdc = CreateCompatibleDC(win_dc);
    let bmp = CreateCompatibleBitmap(win_dc, rc.right, rc.bottom);
    let old_bmp = SelectObject(hdc, bmp as _);

    const BG: COLORREF = rgb(28, 30, 33);
    const EDGE: COLORREF = rgb(52, 55, 61);
    const LIME: COLORREF = rgb(190, 242, 100);
    let s = *SCALE.lock().unwrap();
    let t = SINCE.lock().unwrap().map(|i| i.elapsed().as_secs_f32()).unwrap_or(0.0);

    let edge = CreateSolidBrush(EDGE);
    FillRect(hdc, &rc, edge);
    DeleteObject(edge as _);
    let b = CreateSolidBrush(BG);
    let p = CreatePen(PS_NULL, 0, 0);
    let ob = SelectObject(hdc, b as _);
    let op = SelectObject(hdc, p as _);
    RoundRect(hdc, 1, 1, rc.right, rc.bottom, rc.bottom - 2, rc.bottom - 2);
    SelectObject(hdc, ob);
    SelectObject(hdc, op);
    DeleteObject(b as _);
    DeleteObject(p as _);

    // pulsing dot: a soft ring grows and fades every second, the dot itself breathes
    let cy = rc.bottom / 2;
    let cx = (14.0 * s) as i32;
    let k = (t % 1.0) / 1.0;
    let ring = ((4.0 + 6.0 * k) * s) as i32;
    ellipse(hdc, cx, cy, ring, mix(LIME, BG, 0.35 + 0.65 * k));
    ellipse(hdc, cx, cy, ((3.6 + 0.6 * (t * 6.28).sin()) * s) as i32, LIME);

    SetBkMode(hdc, TRANSPARENT as _);
    let face = wide("Segoe UI");
    let f = CreateFontW(-((12.0 * s) as i32), 0, 0, 0, FW_BOLD as i32, 0, 0, 0, DEFAULT_CHARSET as _, OUT_DEFAULT_PRECIS as _,
        CLIP_DEFAULT_PRECIS as _, CLEARTYPE_QUALITY as _, (DEFAULT_PITCH | FF_DONTCARE) as _, face.as_ptr());
    let of = SelectObject(hdc, f as _);
    SetTextColor(hdc, rgb(236, 236, 230));
    let text = wide("AUTO");
    let mut r = RECT { left: cx + (11.0 * s) as i32, top: 0, right: rc.right - (6.0 * s) as i32, bottom: rc.bottom };
    DrawTextW(hdc, text.as_ptr(), -1, &mut r, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
    SelectObject(hdc, of);
    DeleteObject(f as _);

    BitBlt(win_dc, 0, 0, rc.right, rc.bottom, hdc, 0, 0, SRCCOPY);
    SelectObject(hdc, old_bmp);
    DeleteObject(bmp as _);
    DeleteDC(hdc);
    EndPaint(hwnd, &ps);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Shows the badge with the popup on the right, then on the left, and prints where the badge sat:
    /// `cargo test badge_side -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn badge_side() {
        let rect = || unsafe {
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(*WINDOW.get().unwrap() as HWND, &mut r);
            (r.left, r.top)
        };
        let pause = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
        crate::osd::configure("bottom-right", "normal", "normal", 96);
        set_running(true);
        pause(800);
        println!("popup bottom-right -> badge at {:?}", rect());
        crate::osd::configure("top-left", "normal", "normal", 96);
        pause(500);
        println!("popup top-left     -> badge at {:?}", rect());
        crate::osd::configure("top-right", "normal", "normal", 96);
        pause(500);
        println!("popup top-right    -> badge at {:?}", rect());
        set_running(false);
        pause(200);
    }
}
