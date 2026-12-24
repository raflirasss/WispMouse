//! Software autoclicker (like OP Auto Clicker): a hotkey starts/stops clicks sent through Windows `SendInput`.
//! Nothing is sent to the mouse itself. Clicks that would land on Wispmouse's own window or tray menu are left out, so
//! it never changes a setting (the window locks itself as well while this runs, src/aclock.ts).
//!
//! The hotkey is read with `GetAsyncKeyState` (no keyboard/mouse hook, so no input delay). While idle the
//! thread checks every 10 ms; while clicking, a high-resolution waitable timer keeps short intervals (down to
//! 1 ms) steady.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, POINT};
use windows_sys::Win32::System::Threading::{CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject, INFINITE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
    MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEINPUT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetCursorPos, GetForegroundWindow, GetWindowLongW, GetWindowThreadProcessId, SetCursorPos, WindowFromPoint, GA_ROOT,
    GWL_EXSTYLE, WS_EX_TRANSPARENT,
};

const VK_LBUTTON: u16 = 0x01;
const VK_RBUTTON: u16 = 0x02;
const VK_MBUTTON: u16 = 0x04;
const VK_ESCAPE: u16 = 0x1B;
const VK_CONTROL: u16 = 0x11;
const VK_MENU: u16 = 0x12;
const VK_F6: u16 = 0x75;
const CREATE_WAITABLE_TIMER_HIGH_RESOLUTION: u32 = 0x2;
const TIMER_ALL_ACCESS: u32 = 0x1F0003;
const POLL: Duration = Duration::from_millis(10);

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Listen for the hotkey at all.
    pub enabled: bool,
    /// Windows virtual-key code (keyboard key, or 4 middle / 5 side back / 6 side forward mouse button).
    pub hotkey: u16,
    /// true = clicks while the hotkey is held; false = press to start, press again to stop.
    pub hold: bool,
    /// Time between clicks, at least 1 ms.
    pub interval_ms: u32,
    /// Random extra ± ms per click.
    pub jitter_ms: u32,
    /// 0 left, 1 right, 2 middle
    pub button: u8,
    pub double: bool,
    /// 0 = until stopped
    pub repeat: u32,
    /// Click at this screen position instead of where the cursor is.
    pub fixed: Option<(i32, i32)>,
}

impl Default for Config {
    fn default() -> Self {
        Config { enabled: false, hotkey: VK_F6, hold: false, interval_ms: 100, jitter_ms: 0, button: 0, double: false, repeat: 0, fixed: None }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.interval_ms < 1 {
            return Err("interval minimal 1 ms".into());
        }
        if self.button > 2 {
            return Err("tombol klik tidak valid".into());
        }
        if self.hotkey == 0 || self.hotkey > 0xFE {
            return Err("hotkey tidak valid".into());
        }
        // the clicks themselves would press the hotkey
        if [VK_LBUTTON, VK_RBUTTON].contains(&self.hotkey) || (self.hotkey == VK_MBUTTON && self.button == 2) {
            return Err("hotkey tidak boleh tombol yang sama dengan yang diklik (atau klik kiri/kanan)".into());
        }
        Ok(())
    }
}

pub static RUNNING: AtomicBool = AtomicBool::new(false);

fn down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 }
}

fn emergency() -> bool {
    down(VK_CONTROL) && down(VK_MENU) && down(VK_ESCAPE)
}

fn locked() -> bool {
    unsafe { GetForegroundWindow().is_null() }
}

/// One of Wispmouse's own windows is at `at`, or under the cursor. Its popups and the AUTO badge let clicks through
/// (WS_EX_TRANSPARENT), so they don't count.
fn on_own_window(at: Option<(i32, i32)>) -> bool {
    unsafe {
        let mut p = POINT { x: 0, y: 0 };
        match at {
            Some((x, y)) => p = POINT { x, y },
            None if GetCursorPos(&mut p) == 0 => return false,
            None => {}
        }
        // the page is a child window of WebView2's process: ask the window it sits in
        let top = GetAncestor(WindowFromPoint(p), GA_ROOT);
        let mut pid = 0u32;
        GetWindowThreadProcessId(top, &mut pid);
        pid == std::process::id() && GetWindowLongW(top, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT == 0
    }
}

/// False = nothing sent: the click would have landed on Wispmouse itself.
fn click(cfg: &Config) -> bool {
    if on_own_window(cfg.fixed) {
        return false;
    }
    let (d, u) = match cfg.button {
        1 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        2 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    };
    let ev = |flags| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
    };
    let mut inputs = vec![ev(d), ev(u)];
    if cfg.double {
        inputs.extend([ev(d), ev(u)]);
    }
    unsafe {
        if let Some((x, y)) = cfg.fixed {
            SetCursorPos(x, y);
        }
        SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32);
    }
    true
}

/// Precise sleeps for short intervals (the default Windows timer is ~15 ms coarse).
struct Timer(HANDLE);

impl Timer {
    fn new() -> Self {
        Timer(unsafe { CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS) })
    }
    fn sleep(&self, d: Duration) {
        if self.0.is_null() {
            return std::thread::sleep(d);
        }
        let due = -((d.as_nanos() / 100).max(1) as i64); // relative, in 100 ns
        unsafe {
            if SetWaitableTimer(self.0, &due, 0, None, std::ptr::null(), 0) != 0 {
                WaitForSingleObject(self.0, INFINITE);
            } else {
                std::thread::sleep(d);
            }
        }
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CloseHandle(self.0) };
        }
    }
}

/// Tiny xorshift for the ± jitter (no extra crate).
struct Rng(u64);
impl Rng {
    fn next(&mut self, max: u32) -> u32 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % (max as u64 + 1)) as u32
    }
}

/// `on_change(running)` is called when clicking starts or stops (popup, tray, window).
pub fn start(cfg: Arc<Mutex<Config>>, on_change: impl Fn(bool, &Config) + Send + 'static) {
    let _ = std::thread::Builder::new().name("autoclick".into()).spawn(move || {
        let timer = Timer::new();
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        let mut rng = Rng(seed | 1);
        let mut was_down = false;
        loop {
            let c = cfg.lock().unwrap().clone();
            if !c.enabled {
                was_down = false;
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
            let pressed = down(c.hotkey);
            let edge = pressed && !was_down;
            was_down = pressed;
            let go = if c.hold { pressed } else { edge };
            if !go || locked() {
                std::thread::sleep(POLL);
                continue;
            }

            RUNNING.store(true, Ordering::Relaxed);
            on_change(true, &c);
            let interval = Duration::from_millis(c.interval_ms as u64);
            let mut next = Instant::now();
            let mut count = 0u32;
            'run: loop {
                count = count.saturating_add(click(&c) as u32);
                if c.repeat > 0 && count >= c.repeat {
                    break;
                }
                let jitter = if c.jitter_ms > 0 { rng.next(c.jitter_ms * 2) as i64 - c.jitter_ms as i64 } else { 0 };
                next += Duration::from_millis((c.interval_ms as i64 + jitter).max(1) as u64);
                let now = Instant::now();
                if next + Duration::from_secs(1) < now {
                    next = now; // never fire a burst to catch up
                }
                // wait for the next click, checking the hotkey at least every 10 ms
                loop {
                    let p = down(c.hotkey);
                    let stop = if c.hold { !p } else { p && !was_down };
                    was_down = p;
                    if stop || emergency() || locked() || !cfg.lock().unwrap().enabled {
                        break 'run;
                    }
                    let left = next.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    timer.sleep(left.min(if interval < POLL { left } else { POLL }));
                }
            }
            RUNNING.store(false, Ordering::Relaxed);
            on_change(false, &c);
            // after a toggle-stop, wait for the key to be released so it does not start again at once
            while down(c.hotkey) {
                std::thread::sleep(POLL);
            }
            was_down = false;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_rules() {
        assert!(Config::default().validate().is_ok());
        assert!(Config { interval_ms: 0, ..Default::default() }.validate().is_err());
        assert!(Config { hotkey: VK_LBUTTON, ..Default::default() }.validate().is_err());
        assert!(Config { hotkey: VK_MBUTTON, button: 2, ..Default::default() }.validate().is_err());
        assert!(Config { hotkey: VK_MBUTTON, button: 0, ..Default::default() }.validate().is_ok());
        assert!(Config { button: 3, ..Default::default() }.validate().is_err());
    }
}
