//! AUTO badge: a small box on the screen while the software autoclicker runs, so it is never forgotten. It says what is
//! being clicked and how fast, how many clicks and how long so far, and how to stop. Plain Win32/GDI (no WebView) in the
//! popup's colours, always on top, ignores the mouse (clicks go through), never takes focus.
//!
//! It sits on one of the popup's six spots. The popup goes first: where the two would overlap, the badge takes the spot
//! next to it (`clear_of`). The window and its thread are created on first use; the timer only runs while it is shown.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::autoclick::{key_name, Config, Plan, CLICKS};
use crate::i18n::{is_en, t};
use crate::osd::{font, mix, pal, round, text_w, wide};

/// Something changed: show, hide or move.
const WM_SET: u32 = WM_APP + 1;
const TICK: usize = 1;
const SAMPLE_MS: u64 = 2600;
const H: f32 = 46.0;
const MARGIN: f32 = 12.0;
/// Where the text starts, and the space after it.
const TEXT_X: f32 = 34.0;
const PAD: f32 = 16.0;
/// About as wide as it gets: "AUTO  Left button · 1000/s" over "1,234,567 clicks · 1:01:15 · F6 = stop".
const USUAL_W: f32 = 272.0;

struct State {
    enabled: bool,
    /// the chosen spot, as `osd::pos_code`
    pos: u8,
    run: Option<Run>,
    sample_until: Option<Instant>,
}

struct Run {
    plan: Plan,
    /// how to stop: "F6 = stop"
    stop: String,
    since: Instant,
}

static STATE: Mutex<State> = Mutex::new(State { enabled: true, pos: 5, run: None, sample_until: None });
static WINDOW: OnceLock<usize> = OnceLock::new();
static STARTED: AtomicBool = AtomicBool::new(false);
/// Scale of its monitor and its width (at 100 %) while shown; the width only grows, so the box never twitches.
static SIZE_NOW: Mutex<(f32, f32)> = Mutex::new((1.0, 0.0));

fn state() -> std::sync::MutexGuard<'static, State> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The software autoclicker started (with these settings) or stopped.
pub fn set_running(cfg: Option<&Config>) {
    let run = cfg.map(|c| Run { plan: c.plan(), stop: stop_text(c), since: Instant::now() });
    {
        let mut s = state();
        s.run = run;
        s.sample_until = None;
    }
    refresh();
}

/// On or off and the spot, from the Autoclicker tab.
pub fn configure(on: bool, pos: &str) {
    {
        let mut s = state();
        s.enabled = on;
        s.pos = crate::osd::pos_code(pos);
    }
    refresh();
}

/// The popup's spot or size changed: it goes first.
pub fn popup_moved() {
    refresh();
}

/// Shows the badge for a moment, to see where it will be.
pub fn sample() {
    state().sample_until = Some(Instant::now() + Duration::from_millis(SAMPLE_MS));
    refresh();
}

fn wanted() -> bool {
    let s = state();
    s.enabled && (s.run.is_some() || s.sample_until.is_some_and(|t| t > Instant::now()))
}

fn refresh() {
    if let Some(&h) = WINDOW.get() {
        unsafe { PostMessageW(h as HWND, WM_SET, 0, 0) };
    } else if wanted() && !STARTED.swap(true, Ordering::Relaxed) {
        let _ = std::thread::Builder::new().name("ac-indicator".into()).spawn(|| unsafe { run() }); // shows itself
    }
}

// ---------------------------------------------------------------- texts

/// A number with at most one decimal: "10", "2,5".
fn num(v: f64) -> String {
    let s = format!("{v:.1}");
    let s = s.strip_suffix(".0").unwrap_or(&s);
    if is_en() { s.into() } else { s.replace('.', ",") }
}

/// 1234567 -> "1.234.567" ("1,234,567" in English).
fn thousands(n: u32) -> String {
    let d = n.to_string();
    let mut s = String::new();
    for (i, c) in d.chars().enumerate() {
        if i > 0 && (d.len() - i) % 3 == 0 {
            s.push(if is_en() { ',' } else { '.' });
        }
        s.push(c);
    }
    s
}

/// 75 s -> "1:15", with hours "1:01:15".
fn clock(d: Duration) -> String {
    let s = d.as_secs();
    if s >= 3600 { format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60) } else { format!("{}:{:02}", s / 60, s % 60) }
}

/// What a run does, in a few words: "Klik kiri · 10/dtk", "E · tiap 5 dtk", "Klik kanan ditahan".
pub fn does(p: &Plan) -> String {
    let what = match (p.key, p.button) {
        (0, 1) => t("Klik kanan").to_string(),
        (0, 2) => t("Klik tengah").to_string(),
        (0, _) => t("Klik kiri").to_string(),
        (k, _) => key_name(k),
    };
    if p.keep {
        return format!("{what} {}", t("ditahan"));
    }
    let s = p.period.as_secs_f64();
    if s <= 1.0 {
        format!("{what} · {}/{}", num(1.0 / s), t("dtk"))
    } else if s < 60.0 {
        format!("{what} · {} {} {}", t("tiap"), num(s), t("dtk"))
    } else {
        format!("{what} · {} {}", t("tiap"), clock(p.period))
    }
}

fn stop_text(c: &Config) -> String {
    let key = key_name(c.hotkey);
    if c.hold { format!("{} {key}", t("lepas")) } else { format!("{key} = stop") }
}

/// The second line: clicks and time so far (with their limit, if any), and how to stop.
fn progress(p: &Plan, clicks: u32, ran: Duration, stop: &str) -> String {
    let mut parts = Vec::new();
    if let Some(left) = p.delay.checked_sub(ran).filter(|d| !d.is_zero()) {
        parts.push(format!("{} {} {}", t("Mulai dalam"), left.as_secs_f32().ceil(), t("dtk")));
    } else {
        if !p.keep {
            let of = if p.repeat > 0 { format!(" / {}", thousands(p.repeat)) } else { String::new() };
            let unit = if p.key > 0 { "×".into() } else { format!(" {}", t("klik")) };
            parts.push(format!("{}{of}{unit}", thousands(clicks)));
        }
        let of = if p.limit.is_zero() { String::new() } else { format!(" / {}", clock(p.limit)) };
        parts.push(format!("{}{of}", clock(ran - p.delay)));
    }
    parts.push(stop.into());
    parts.join(" · ")
}

/// Both lines as they are now, and how long this has been up (for the pulse).
fn lines() -> (String, String, f32) {
    let s = state();
    match &s.run {
        Some(r) => {
            let ran = r.since.elapsed();
            (does(&r.plan), progress(&r.plan, CLICKS.load(Ordering::Relaxed), ran, &r.stop), ran.as_secs_f32())
        }
        None => {
            let left = s.sample_until.map_or(0.0, |t| t.saturating_duration_since(Instant::now()).as_secs_f32());
            let p = Plan { period: Duration::from_millis(100), ..Default::default() };
            (t("contoh").into(), progress(&p, 1234, Duration::from_secs(123), "F6 = stop"), SAMPLE_MS as f32 / 1000.0 - left)
        }
    }
}

// ---------------------------------------------------------------- window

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
    SetLayeredWindowAttributes(hwnd, 0, 240, LWA_ALPHA);
    let _ = WINDOW.set(hwnd as usize);
    PostMessageW(hwnd, WM_SET, 0, 0);
    let mut msg: MSG = std::mem::zeroed();
    while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
        TranslateMessage(&msg);
        DispatchMessageW(&msg);
    }
}

/// The spot for a badge `w` wide that asked for `want`, on a screen `screen` wide with the popup on `popup`, up to
/// `popup_w` wide (all at 100 %): `want` itself, else the nearest one beside the popup, else the other end of the screen.
fn clear_of(want: u8, popup: u8, popup_w: f32, w: f32, screen: f32) -> u8 {
    let (row, col) = (want / 3, want % 3);
    if row != popup / 3 {
        return want;
    }
    let span = |col: u8, w: f32, edge: f32| {
        let x = match col {
            0 => edge,
            1 => (screen - w) / 2.0,
            _ => screen - w - edge,
        };
        (x, x + w)
    };
    let (left, right) = span(popup % 3, popup_w, crate::osd::EDGE);
    let order = match (col, popup % 3) {
        (0, _) => [0, 1, 2],
        (1, 2) => [1, 0, 2],
        (1, _) => [1, 2, 0],
        _ => [2, 1, 0],
    };
    let free = |c: &u8| {
        let (a, b) = span(*c, w, MARGIN);
        b + MARGIN <= left || a >= right + MARGIN
    };
    order.into_iter().find(free).map_or((1 - row) * 3 + col, |c| row * 3 + c)
}

/// Width (at 100 %) for what it says now.
unsafe fn width(s: f32) -> f32 {
    let (does, progress, _) = lines();
    let dc = CreateCompatibleDC(std::ptr::null_mut());
    let (bold, small) = (font(13.0 * s, FW_BOLD as i32), font(12.0 * s, FW_SEMIBOLD as i32));
    let w = text_w(dc, bold, &format!("AUTO  {does}")).max(text_w(dc, small, &progress));
    DeleteObject(bold as _);
    DeleteObject(small as _);
    DeleteDC(dc);
    // in steps, so counting up does not move it all the time
    ((TEXT_X + w as f32 / s + PAD) / 16.0).ceil() * 16.0
}

unsafe fn monitor_under_cursor() -> HMONITOR {
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST)
}

/// Work area and scale.
unsafe fn area(mon: HMONITOR) -> (RECT, f32) {
    let mut mi: MONITORINFO = std::mem::zeroed();
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    GetMonitorInfoW(mon, &mut mi);
    let (mut dx, mut dy) = (96u32, 96u32);
    GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy);
    (mi.rcWork, dx as f32 / 96.0)
}

/// The spot for a badge `w` wide (at 100 %) in this area, with the popup where it is set now.
fn spot_in(work: &RECT, s: f32, w: f32) -> u8 {
    let (popup, popup_w) = crate::osd::spot();
    clear_of(state().pos, popup, popup_w, w, (work.right - work.left) as f32 / s)
}

/// Where the badge goes now, for the Autoclicker tab: the chosen spot, or the one it moved to for the popup.
pub fn spot_now() -> &'static str {
    let (work, s) = unsafe { area(monitor_under_cursor()) };
    ["bottom-left", "bottom", "bottom-right", "top-left", "top", "top-right"][spot_in(&work, s, USUAL_W) as usize]
}

/// `fresh`: on the monitor the cursor is on now; else it stays on its own.
unsafe fn place(hwnd: HWND, fresh: bool) {
    let (work, s) = area(if fresh { monitor_under_cursor() } else { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) });
    let w100 = {
        let mut size = SIZE_NOW.lock().unwrap_or_else(|e| e.into_inner());
        let w = width(s).max(if fresh { 0.0 } else { size.1 });
        *size = (s, w);
        w
    };
    let spot = spot_in(&work, s, w100);
    let (w, h, m) = ((w100 * s) as i32, (H * s) as i32, (MARGIN * s) as i32);
    let x = match spot % 3 {
        0 => work.left + m,
        1 => (work.left + work.right - w) / 2,
        _ => work.right - w - m,
    };
    let y = if spot >= 3 { work.top + m } else { work.bottom - h - m };
    SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_NOACTIVATE);
    let r = (16.0 * s) as i32;
    SetWindowRgn(hwnd, CreateRoundRectRgn(0, 0, w + 1, h + 1, r, r), 1);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SET => {
            if wanted() {
                let fresh = IsWindowVisible(hwnd) == 0;
                place(hwnd, fresh);
                InvalidateRect(hwnd, std::ptr::null(), 0);
                if fresh {
                    ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    SetTimer(hwnd, TICK, 33, None);
                }
            } else {
                KillTimer(hwnd, TICK);
                ShowWindow(hwnd, SW_HIDE);
            }
            0
        }
        WM_TIMER => {
            let (s, w) = *SIZE_NOW.lock().unwrap_or_else(|e| e.into_inner());
            if !wanted() {
                PostMessageW(hwnd, WM_SET, 0, 0); // the sample is over
            } else if width(s) > w {
                place(hwnd, false);
            }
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

unsafe fn dot(hdc: HDC, cx: i32, cy: i32, r: i32, c: COLORREF) {
    round(hdc, RECT { left: cx - r, top: cy - r, right: cx + r, bottom: cy + r }, r * 2 + 1, c);
}

unsafe fn paint(hwnd: HWND) {
    let mut ps: PAINTSTRUCT = std::mem::zeroed();
    let win_dc = BeginPaint(hwnd, &mut ps);
    let mut rc: RECT = std::mem::zeroed();
    GetClientRect(hwnd, &mut rc);
    let hdc = CreateCompatibleDC(win_dc);
    let bmp = CreateCompatibleBitmap(win_dc, rc.right, rc.bottom);
    let old_bmp = SelectObject(hdc, bmp as _);

    let p = pal();
    let s = SIZE_NOW.lock().unwrap_or_else(|e| e.into_inner()).0;
    let at = |v: f32| (v * s) as i32;
    let (does, progress, up) = lines();

    round(hdc, rc, at(16.0), p.edge);
    round(hdc, RECT { left: 1, top: 1, right: rc.right - 1, bottom: rc.bottom - 1 }, at(16.0) - 2, p.bg);

    // pulsing dot: a soft ring grows and fades every second, the dot itself breathes
    let (cx, cy) = (at(18.0), rc.bottom / 2);
    let k = up % 1.0;
    dot(hdc, cx, cy, at(4.0 + 6.0 * k), mix(p.accent, p.bg, 0.35 + 0.65 * k));
    dot(hdc, cx, cy, at(4.2 + 0.6 * (up * std::f32::consts::TAU).sin()), p.accent);

    SetBkMode(hdc, TRANSPARENT as _);
    let write = |f: HFONT, c: COLORREF, x: i32, top: f32, bottom: f32, text: &str| {
        let old = SelectObject(hdc, f as _);
        SetTextColor(hdc, c);
        let mut r = RECT { left: x, top: at(top), right: rc.right, bottom: at(bottom) };
        DrawTextW(hdc, wide(text).as_ptr(), -1, &mut r, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
        SelectObject(hdc, old);
    };
    let (bold, small) = (font(13.0 * s, FW_BOLD as i32), font(12.0 * s, FW_SEMIBOLD as i32));
    write(bold, p.accent, at(TEXT_X), 5.0, 23.0, "AUTO");
    write(bold, p.text, at(TEXT_X) + text_w(hdc, bold, "AUTO  "), 5.0, 23.0, &does);
    write(small, p.muted, at(TEXT_X), 22.0, 40.0, &progress);
    DeleteObject(bold as _);
    DeleteObject(small as _);

    BitBlt(win_dc, 0, 0, rc.right, rc.bottom, hdc, 0, 0, SRCCOPY);
    SelectObject(hdc, old_bmp);
    DeleteObject(bmp as _);
    DeleteDC(hdc);
    EndPaint(hwnd, &ps);
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEC: Duration = Duration::from_secs(1);

    #[test]
    fn the_popup_goes_first() {
        // screen 1920 wide, popup up to 560, badge 240
        let at = |want, popup| clear_of(want, popup, 560.0, 240.0, 1920.0);
        for want in 0..6 {
            for popup in 0..6 {
                let got = at(want, popup);
                assert_ne!(got, popup);
                assert_eq!(got / 3, want / 3, "it stays in its row");
                assert!(want == popup || got == want, "it moves only when it has to");
            }
        }
        assert_eq!([at(3, 3), at(5, 5), at(4, 4), at(1, 1)], [4, 4, 5, 2]); // the spot next to it
    }

    #[test]
    fn they_never_overlap_on_a_small_screen() {
        // the centre is too close to a wide popup in the corner: the other corner
        assert_eq!(clear_of(3, 3, 728.0, 256.0, 1280.0), 5);
        assert_eq!(clear_of(4, 5, 728.0, 256.0, 1280.0), 3);
        // no room beside it at all: the other row
        assert_eq!(clear_of(3, 4, 728.0, 256.0, 800.0), 0);
        assert_eq!(clear_of(1, 1, 728.0, 256.0, 800.0), 4);
    }

    #[test]
    fn it_says_what_happens() {
        let _alone = crate::i18n::LANG_IN_TESTS.lock();
        crate::i18n::set("en");
        assert_eq!([thousands(7), thousands(1234), thousands(1234567)], ["7", "1,234", "1,234,567"]);
        assert_eq!([clock(SEC * 5), clock(SEC * 75), clock(SEC * 3675)], ["0:05", "1:15", "1:01:15"]);
        let p = |ms| Plan { period: Duration::from_millis(ms), ..Default::default() };
        assert_eq!([does(&p(100)), does(&p(400)), does(&p(1500)), does(&p(90_000))], ["Left button · 10/s", "Left button · 2.5/s", "Left button · every 1.5 s", "Left button · every 1:30"]);
        assert_eq!(does(&Plan { button: 1, keep: true, ..p(100) }), "Right button held down");
        assert_eq!(does(&Plan { key: 0x45, ..p(50) }), "E · 20/s");

        assert_eq!(progress(&p(100), 1234, SEC * 42, "F6 = stop"), "1,234 clicks · 0:42 · F6 = stop");
        let timed = Plan { delay: SEC * 3, limit: SEC * 60, repeat: 100, ..p(100) };
        assert_eq!(progress(&timed, 0, Duration::from_millis(500), "F6 = stop"), "Starts in 3 s · F6 = stop");
        assert_eq!(progress(&timed, 12, SEC * 10, "F6 = stop"), "12 / 100 clicks · 0:07 / 1:00 · F6 = stop");
        assert_eq!(progress(&Plan { key: 0x45, ..p(50) }, 5, SEC, "x"), "5× · 0:01 · x");
        assert_eq!(progress(&Plan { keep: true, ..p(50) }, 1, SEC, "x"), "0:01 · x");

        crate::i18n::set("id");
        assert_eq!([does(&p(400)), does(&p(1500))], ["Klik kiri · 2,5/dtk", "Klik kiri · tiap 1,5 dtk"]);
        assert_eq!(progress(&p(100), 1234, SEC * 42, "F6 = stop"), "1.234 klik · 0:42 · F6 = stop");
        crate::i18n::set("en");
    }

    /// The real badge on every spot, with the popup where it is asked for as well. Prints both places:
    /// `cargo test badge_spots -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn badge_spots() {
        let pause = |ms| std::thread::sleep(Duration::from_millis(ms));
        let rect = |class: &str| unsafe {
            let mut r: RECT = std::mem::zeroed();
            GetWindowRect(FindWindowW(wide(class).as_ptr(), std::ptr::null()), &mut r);
            r
        };
        let hits = |a: &RECT, b: &RECT| a.left < b.right && b.left < a.right && a.top < b.bottom && b.top < a.bottom;
        crate::osd::start();
        pause(200);
        let spots = crate::osd::POSITIONS;
        for popup in spots {
            crate::osd::configure(popup, "long", "normal", 100);
            crate::osd::show(crate::osd::Msg::new(crate::osd::Kind::Info, "Autoclicker", "ON · Left button · 10/s"));
            for badge in spots {
                configure(true, badge);
                sample();
                pause(250);
                let (b, o) = (rect("WispmouseAcBadge"), rect("WispmouseOsd"));
                println!("popup {popup:12} badge {badge:12} -> {:5},{:5}  {}x{}", b.left, b.top, b.right - b.left, b.bottom - b.top);
                assert!(!hits(&b, &o), "they overlap");
            }
        }
    }

    /// The badge as it looks while running, plain and with everything on, in Indonesian and English:
    /// `cargo test badge_look -- --ignored`
    #[test]
    #[ignore]
    fn badge_look() {
        let pause = |ms| std::thread::sleep(Duration::from_millis(ms));
        let _alone = crate::i18n::LANG_IN_TESTS.lock();
        configure(true, "top-left");
        let plain = Config { cps: 20.0, ..Default::default() };
        let full = Config { advanced: Some(true), repeat: 5000, limit_s: 90, key: 0x45, hold: true, ..plain.clone() };
        for lang in ["id", "en"] {
            crate::i18n::set(lang);
            for (c, clicks) in [(&plain, 1234), (&full, 87)] {
                CLICKS.store(clicks, Ordering::Relaxed);
                set_running(Some(c));
                pause(900);
            }
        }
        set_running(None);
        pause(150);
        assert_eq!(unsafe { IsWindowVisible(FindWindowW(wide("WispmouseAcBadge").as_ptr(), std::ptr::null())) }, 0);
    }
}
