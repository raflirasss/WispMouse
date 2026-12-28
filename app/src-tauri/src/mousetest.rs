//! The mouse tests that need every report of the mouse (Alat > Tes mouse): how many reports a second really reach this
//! PC, how far the mouse moved (real DPI) and every step of the wheel. The page works out what they mean.
//!
//! Windows 11 hands raw input at full speed only to the program in front, and only while the pointer is not over a
//! window of another process. Everyone else gets a merged copy, 125 a second, and each message says which of the two
//! it is (`RIM_INPUT` or `RIM_INPUTSINK`). The page is WebView2, which is another process. So an invisible window of
//! ours lies over the page during a test, and messages of the merged copy are never counted: a wrong 125 Hz cannot
//! come out of this. A click on that window ends the test.
//!
//! Only counts and times are kept, never where the pointer was. Nothing is sent to the mouse.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

use crate::osd::wide;
use crate::stats;

/// The window hears the count this often.
const TICK: Duration = Duration::from_millis(100);
/// The page ends a test itself when it has enough; one that nobody finishes ends after the time the page gives, or this.
const LONGEST: u64 = 60;
/// A longer pause than this between two reports is a hand that stopped, not a slow mouse (125 Hz = 8 ms).
const STOPPED: Duration = Duration::from_millis(30);

/// Checked for every message of every mouse, so it is not behind the lock.
static RUNNING: AtomicBool = AtomicBool::new(false);
static TEST: Mutex<Option<Test>> = Mutex::new(None);
/// The invisible window (0 = none).
static COVER: AtomicIsize = AtomicIsize::new(0);

#[derive(Default)]
struct Test {
    number: u32,
    mice: HashMap<isize, Mouse>,
    /// Steps of the wheel since the last tick, of any mouse: 120 is one notch forward, -120 one back.
    wheel: Vec<i16>,
    ended: Option<&'static str>,
}

#[derive(Default)]
struct Mouse {
    id: String,
    supported: bool,
    last: Option<Instant>,
    /// Since the last tick: reports, and how long the mouse was moving for them.
    n: u32,
    moving: Duration,
    /// Since the start of the test: reports, and how far it moved in counts.
    total: u32,
    x: i64,
    y: i64,
}

impl Mouse {
    fn report(&mut self, now: Instant) {
        if let Some(gap) = self.last.map(|l| now.saturating_duration_since(l)).filter(|g| *g <= STOPPED) {
            (self.n, self.total) = (self.n + 1, self.total + 1);
            self.moving += gap;
        }
        self.last = Some(now);
    }
}

/// What came in from the mouse that moves most.
#[derive(Serialize, Clone, Debug, Default, PartialEq)]
pub struct Tick {
    /// "373B:10C9"; "" before any mouse moved.
    pub id: String,
    pub supported: bool,
    /// Since the last tick: `n` reports in `ms` of movement, and the steps of the wheel.
    pub n: u32,
    pub ms: f64,
    pub wheel: Vec<i16>,
    /// Counts from where the test started.
    pub x: i64,
    pub y: i64,
    /// Set in the last one: "time", "click" (on the page), "away" (another program came in front) or "stop"
    pub done: Option<&'static str>,
}

impl Test {
    fn tick(&mut self) -> Tick {
        let (wheel, done) = (std::mem::take(&mut self.wheel), self.ended);
        let out = match self.mice.values().max_by_key(|m| m.total) {
            Some(m) => Tick { id: m.id.clone(), supported: m.supported, n: m.n, ms: m.moving.as_secs_f64() * 1000.0, wheel, x: m.x, y: m.y, done },
            None => Tick { wheel, done, ..Default::default() },
        };
        for m in self.mice.values_mut() {
            (m.n, m.moving) = (0, Duration::ZERO);
        }
        out
    }
}

fn test() -> MutexGuard<'static, Option<Test>> {
    TEST.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn running() -> bool {
    RUNNING.load(Ordering::Relaxed)
}

/// One message of a mouse at full speed (stats.rs leaves out the merged copy, software clicks and touchpads).
pub fn report(dev: isize, id: &str, supported: bool, (dx, dy): (i32, i32), wheel: i16) {
    if let Some(t) = test().as_mut() {
        let m = t.mice.entry(dev).or_insert_with(|| Mouse { id: id.into(), supported, ..Default::default() });
        m.report(Instant::now());
        (m.x, m.y) = (m.x + dx as i64, m.y + dy as i64);
        if wheel != 0 {
            t.wheel.push(wheel);
        }
    }
}

/// Starts a test of at most `secs`; the window hears "mouse-test" ten times a second until one with `done`. Not async on
/// purpose: the cover has to be made on the main thread, which owns the window under it.
#[tauri::command]
pub fn mouse_test_start(app: AppHandle, secs: u64) -> Result<(), String> {
    let window = app.get_webview_window("settings").ok_or("Jendela tidak ditemukan.")?;
    let owner = window.hwnd().map_err(|e| e.to_string())?.0 as isize;
    end("stop");
    let number = {
        let mut t = test();
        let number = t.as_ref().map_or(1, |t| t.number + 1);
        *t = Some(Test { number, ..Default::default() });
        number
    };
    let cover = unsafe { cover(owner as HWND) } as isize;
    if cover == 0 {
        *test() = None;
        return Err("Tes tidak bisa dimulai. Coba lagi.".into());
    }
    COVER.store(cover, Ordering::Relaxed);
    RUNNING.store(true, Ordering::Relaxed);
    stats::again();
    std::thread::spawn(move || {
        let from = Instant::now();
        loop {
            std::thread::sleep(TICK);
            if from.elapsed().as_secs() >= secs.min(LONGEST) {
                end("time");
            } else if unsafe { GetForegroundWindow() } as isize != owner {
                end("away");
            }
            let tick = match test().as_mut().filter(|t| t.number == number) {
                Some(t) => t.tick(),
                None => return, // the next test took over
            };
            let over = tick.done.is_some();
            let _ = app.emit("mouse-test", tick);
            if over {
                return;
            }
        }
    });
    Ok(())
}

#[tauri::command]
pub fn mouse_test_stop() {
    end("stop");
}

/// Ends the running test, if any: takes the cover away and gives raw input back to whoever still needs it.
fn end(why: &'static str) {
    if let Some(t) = test().as_mut() {
        t.ended.get_or_insert(why);
    }
    if RUNNING.swap(false, Ordering::Relaxed) {
        // closed by the thread that made it; gone already when the window under it was closed
        unsafe { PostMessageW(COVER.swap(0, Ordering::Relaxed) as HWND, WM_CLOSE, 0, 0) };
        stats::again();
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN => {
            end("click");
            0
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => 0, // the page under it does not scroll
        WM_MOUSEACTIVATE => MA_NOACTIVATE as LRESULT,
        _ => DefWindowProcW(h, msg, wp, lp),
    }
}

/// An almost invisible window (alpha 1 of 255: at 0 Windows would look through it) exactly over the page of `owner`.
unsafe fn cover(owner: HWND) -> HWND {
    let hinst = GetModuleHandleW(std::ptr::null());
    let class = wide("WispmouseTestCover");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: hinst,
        hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
        lpszClassName: class.as_ptr(),
        ..std::mem::zeroed()
    };
    RegisterClassW(&wc); // fails from the second test on: it is there already
    let mut r: RECT = std::mem::zeroed();
    let mut at = POINT { x: 0, y: 0 };
    GetClientRect(owner, &mut r);
    ClientToScreen(owner, &mut at);
    let h = CreateWindowExW(
        WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
        class.as_ptr(),
        std::ptr::null(),
        WS_POPUP,
        at.x,
        at.y,
        r.right,
        r.bottom,
        owner,
        std::ptr::null_mut(),
        hinst,
        std::ptr::null(),
    );
    if !h.is_null() {
        SetLayeredWindowAttributes(h, 0, 1, LWA_ALPHA);
        ShowWindow(h, SW_SHOWNOACTIVATE);
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` reports `us` apart, from `t`; returns when the last one came.
    fn run(m: &mut Mouse, mut t: Instant, n: u32, us: u64) -> Instant {
        for _ in 0..n {
            t += Duration::from_micros(us);
            m.report(t);
        }
        t
    }

    fn hz(t: &Tick) -> u32 {
        (t.n as f64 / t.ms * 1000.0).round() as u32
    }

    #[test]
    fn a_pause_of_the_hand_does_not_lower_the_rate() {
        let mut t = Test::default();
        let m = t.mice.entry(1).or_default();
        let last = run(m, Instant::now(), 41, 1000);
        let last = run(m, last + Duration::from_millis(500), 20, 1000); // stood still for half a second
        let tick = t.tick();
        assert_eq!((hz(&tick), tick.n, tick.ms.round()), (1000, 59, 59.0));
        // the next tick starts from zero, and goes on from the last report
        run(t.mice.get_mut(&1).unwrap(), last, 80, 125);
        assert_eq!(hz(&t.tick()), 8000);
        assert_eq!(t.tick().n, 0);
    }

    #[test]
    fn the_wheel_comes_once_and_the_distance_adds_up() {
        *test() = Some(Test::default());
        report(1, "A", true, (300, -4), 0);
        report(1, "A", true, (0, 0), -120);
        report(1, "A", true, (0, 0), 120);
        let first = test().as_mut().unwrap().tick();
        assert_eq!((first.x, first.y, first.wheel), (300, -4, vec![-120, 120]));
        report(1, "A", true, (-100, 0), 0);
        let next = test().take().unwrap().tick();
        assert_eq!((next.x, next.y, next.wheel.len()), (200, -4, 0));
    }

    #[test]
    fn the_mouse_that_moves_most_is_the_one_tested() {
        let mut t = Test::default();
        let now = Instant::now();
        let mouse = |id: &str| Mouse { id: id.into(), supported: id == "A", ..Default::default() };
        run(t.mice.entry(1).or_insert(mouse("A")), now, 50, 2000);
        run(t.mice.entry(2).or_insert(mouse("B")), now, 5, 8000); // bumped
        let tick = t.tick();
        assert_eq!((tick.id.as_str(), tick.supported, hz(&tick), tick.done), ("A", true, 500, None));
        assert_eq!(Test::default().tick(), Tick::default());
    }
}
