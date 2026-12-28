//! Software autoclicker (like OP Auto Clicker): a hotkey starts/stops clicks sent through Windows `SendInput`. With
//! "Advance mode" it can also press a key, keep a button down, go along several points and start or stop on a timer.
//! Nothing is sent to the mouse itself. Clicks that would land on Wispmouse's own window or tray menu are left out, so
//! it never changes a setting (the window locks itself as well while this runs, app/src/pages/aclock.ts).
//!
//! The hotkey is read with `GetAsyncKeyState` (no keyboard/mouse hook, so no input delay). While idle the
//! thread checks every 10 ms; while clicking, a high-resolution waitable timer keeps short intervals (down to
//! 1 ms) steady.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, HWND, POINT};
use windows_sys::Win32::System::Threading::{CreateWaitableTimerExW, SetWaitableTimer, WaitForSingleObject, INFINITE};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetKeyNameTextW, MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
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

/// A place on the screen to click.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
    /// Pause after the click here; 0 = the set speed.
    #[serde(default)]
    pub wait_ms: u32,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Config {
    /// Listen for the hotkey at all.
    pub enabled: bool,
    /// Windows virtual-key code (keyboard key, or 4 middle / 5 side back / 6 side forward mouse button).
    pub hotkey: u16,
    /// true = clicks while the hotkey is held; false = press to start, press again to stop.
    pub hold: bool,
    /// Time between clicks, at least 1 ms. Counts when `cps` is 0.
    pub interval_ms: u32,
    /// Clicks per second, 0 = `interval_ms`. (The fields with their own `default` are not in settings from before
    /// 1.0.13, and have to change nothing there.)
    #[serde(default)]
    pub cps: f64,
    /// How long each click stays down, 0 = up again at once (some games miss that).
    #[serde(default)]
    pub press_ms: u32,
    /// 0 left, 1 right, 2 middle
    pub button: u8,

    /// "Advance mode": while off, everything below is kept but does not count. None = see `advanced()`.
    #[serde(default)]
    pub advanced: Option<bool>,
    /// Random extra ± ms per click.
    pub jitter_ms: u32,
    pub double: bool,
    /// 0 = until stopped
    pub repeat: u32,
    /// Until 1.0.12: the one point to click at. Now in `points`.
    pub fixed: Option<(i32, i32)>,
    /// Clicked one after the other, round and round; none = where the cursor is.
    pub points: Vec<Point>,
    /// Press this key instead of a mouse button (virtual-key code), 0 = mouse.
    pub key: u16,
    /// Press once and keep it down until stopped.
    pub keep: bool,
    /// Seconds between the hotkey and the first click.
    pub delay_s: u32,
    /// Stops by itself after this many seconds, 0 = never.
    pub limit_s: u32,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            enabled: false,
            hotkey: VK_F6,
            hold: false,
            interval_ms: 100,
            cps: 10.0,
            press_ms: 20,
            button: 0,
            advanced: Some(false),
            jitter_ms: 0,
            double: false,
            repeat: 0,
            fixed: None,
            points: Vec::new(),
            key: 0,
            keep: false,
            delay_s: 0,
            limit_s: 0,
        }
    }
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.interval_ms < 1 {
            return Err("interval minimal 1 ms".into());
        }
        if self.cps != 0.0 && !(0.1..=1000.0).contains(&self.cps) {
            return Err("kecepatan harus 0,1 sampai 1000 klik per detik".into());
        }
        if self.press_ms > 1000 {
            return Err("lama tekan maksimal 1000 ms".into());
        }
        if self.button > 2 {
            return Err("tombol klik tidak valid".into());
        }
        if self.hotkey == 0 || self.hotkey > 0xFE {
            return Err("hotkey tidak valid".into());
        }
        // the clicks themselves would press the hotkey
        if [VK_LBUTTON, VK_RBUTTON].contains(&self.hotkey) || (self.hotkey == VK_MBUTTON && self.button == 2 && self.plan().key == 0) {
            return Err("hotkey tidak boleh tombol yang sama dengan yang diklik (atau klik kiri/kanan)".into());
        }
        // 1..=6 are mouse buttons, 0x5B/0x5C the Windows keys, 0x5F puts the PC to sleep
        if self.key != 0 && (!(8..=0xFE).contains(&self.key) || [0x5B, 0x5C, 0x5F].contains(&self.key)) {
            return Err("tombol keyboard tidak valid".into());
        }
        if self.key == self.hotkey {
            return Err("tombol yang ditekan tidak boleh sama dengan hotkey".into());
        }
        if self.points.len() > 50 || self.points.iter().any(|p| p.wait_ms > 86_400_000) {
            return Err("titik klik tidak valid".into());
        }
        if self.delay_s > 3600 || self.limit_s > 86_400 {
            return Err("timer tidak valid".into());
        }
        Ok(())
    }

    /// Advance mode is on. Settings from before it existed: on when one of its settings was in use.
    fn advanced(&self) -> bool {
        self.advanced.unwrap_or(self.jitter_ms > 0 || self.double || self.repeat > 0 || self.fixed.is_some())
    }

    /// What a run with these settings does.
    pub fn plan(&self) -> Plan {
        let simple = Plan {
            period: if self.cps > 0.0 { Duration::from_secs_f64(1.0 / self.cps) } else { Duration::from_millis(self.interval_ms.max(1) as u64) },
            press: Duration::from_millis(self.press_ms as u64),
            button: self.button,
            ..Default::default()
        };
        if !self.advanced() {
            return simple;
        }
        let points = match self.fixed {
            Some((x, y)) if self.points.is_empty() => vec![Point { x, y, wait_ms: 0 }],
            _ => self.points.clone(),
        };
        Plan {
            jitter_ms: self.jitter_ms,
            double: self.double && self.key == 0,
            repeat: self.repeat,
            points: if self.key == 0 { points } else { Vec::new() }, // a key has no place
            key: self.key,
            keep: self.keep,
            delay: Duration::from_secs(self.delay_s as u64),
            limit: Duration::from_secs(self.limit_s as u64),
            ..simple
        }
    }
}

/// What one run does: the settings that count.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Plan {
    pub period: Duration,
    pub press: Duration,
    pub button: u8,
    pub jitter_ms: u32,
    pub double: bool,
    pub repeat: u32,
    pub points: Vec<Point>,
    pub key: u16,
    pub keep: bool,
    pub delay: Duration,
    /// zero = none
    pub limit: Duration,
}

impl Plan {
    /// For `input`: 1..=3 a mouse button, 0x100 + virtual-key code a key.
    fn code(&self) -> u16 {
        if self.key > 0 { 0x100 | self.key } else { self.button as u16 + 1 }
    }

    /// How long a click stays down when the next one is `step` away: never more than half of it, so the speed is kept.
    /// Under 2 ms the timer is too coarse for that (500 clicks a second became 400): up again at once.
    fn held(&self, step: Duration) -> Duration {
        let held = self.press.min(step / if self.double { 4 } else { 2 });
        if held < Duration::from_millis(2) { Duration::ZERO } else { held }
    }

    /// It would end up in Wispmouse itself.
    fn on_own(&self, at: Option<Point>) -> bool {
        if self.key > 0 {
            return is_own(unsafe { GetForegroundWindow() });
        }
        let mut p = POINT { x: 0, y: 0 };
        match at {
            Some(at) => p = POINT { x: at.x, y: at.y },
            None if unsafe { GetCursorPos(&mut p) } == 0 => return false,
            None => {}
        }
        // the page is a child window of WebView2's process: ask the window it sits in
        is_own(unsafe { GetAncestor(WindowFromPoint(p), GA_ROOT) })
    }
}

pub static RUNNING: AtomicBool = AtomicBool::new(false);
/// Clicks (or key presses) of this run so far.
pub static CLICKS: AtomicU32 = AtomicU32::new(0);
/// What is down right now (`Plan::code`), 0 = nothing. Locked while a press or release is sent, so `quit` never comes in
/// between.
static DOWN: Mutex<u16> = Mutex::new(0);
static QUIT: AtomicBool = AtomicBool::new(false);

pub(crate) fn down(vk: u16) -> bool {
    unsafe { GetAsyncKeyState(vk as i32) as u16 & 0x8000 != 0 }
}

/// Ctrl+Alt+Esc
pub(crate) fn emergency() -> bool {
    down(VK_CONTROL) && down(VK_MENU) && down(VK_ESCAPE)
}

fn locked() -> bool {
    unsafe { GetForegroundWindow().is_null() }
}

/// One of Wispmouse's own windows. Its popups and the AUTO badge let clicks through (WS_EX_TRANSPARENT), so they don't count.
pub(crate) fn is_own(top: HWND) -> bool {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(top, &mut pid);
        pid == std::process::id() && GetWindowLongW(top, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT == 0
    }
}

/// Keys whose scan code is shared with one on the number pad.
fn extended(vk: u16) -> bool {
    matches!(vk, 0x21..=0x28 | 0x2D | 0x2E | 0x5B..=0x5D | 0x6F | 0x90 | 0xA3 | 0xA5)
}

/// A key or mouse button as the user knows it ("F6", "Klik tengah").
pub fn key_name(vk: u16) -> String {
    use crate::i18n::t;
    match vk {
        4 => return t("Klik tengah").into(),
        5 => return t("Samping belakang").into(),
        6 => return t("Samping depan").into(),
        _ => {}
    }
    let mut buf = [0u16; 32];
    let n = unsafe {
        let scan = MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC);
        GetKeyNameTextW((scan << 16 | (extended(vk) as u32) << 24) as i32, buf.as_mut_ptr(), buf.len() as i32)
    };
    if n > 0 { String::from_utf16_lossy(&buf[..n as usize]) } else { format!("Key {vk}") }
}

fn input(code: u16, up: bool) -> INPUT {
    if code >= 0x100 {
        let vk = code & 0xFF;
        // the scan code too: many games read only that
        let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
        let flags = if extended(vk) { KEYEVENTF_EXTENDEDKEY } else { 0 } | if up { KEYEVENTF_KEYUP } else { 0 };
        return INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } } };
    }
    let flags = match (code, up) {
        (2, false) => MOUSEEVENTF_RIGHTDOWN,
        (2, true) => MOUSEEVENTF_RIGHTUP,
        (3, false) => MOUSEEVENTF_MIDDLEDOWN,
        (3, true) => MOUSEEVENTF_MIDDLEUP,
        (_, false) => MOUSEEVENTF_LEFTDOWN,
        (_, true) => MOUSEEVENTF_LEFTUP,
    };
    INPUT { r#type: INPUT_MOUSE, Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: 0, dwFlags: flags, time: 0, dwExtraInfo: 0 } } }
}

fn send(list: &[INPUT]) -> bool {
    unsafe { SendInput(list.len() as u32, list.as_ptr(), std::mem::size_of::<INPUT>() as i32) == list.len() as u32 }
}

fn now_down() -> MutexGuard<'static, u16> {
    DOWN.lock().unwrap_or_else(|e| e.into_inner())
}

fn push(code: u16) {
    let mut now = now_down();
    if !QUIT.load(Ordering::SeqCst) {
        *now = code;
        send(&[input(code, false)]);
    }
}

/// Lets go of what is still down. False = Windows did not take it (the screen is locked): try again.
fn let_go() -> bool {
    let mut now = now_down();
    if *now != 0 {
        if !send(&[input(*now, true)]) {
            return false;
        }
        *now = 0;
    }
    true
}

/// Wispmouse closes: no button may stay down after it.
pub fn quit() {
    QUIT.store(true, Ordering::SeqCst);
    let_go();
}

/// It stays open after all: the installer of an update did not start.
pub fn stay() {
    QUIT.store(false, Ordering::SeqCst);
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
        let seed = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos() as u64).unwrap_or(1);
        let mut e = Engine { cfg, timer: Timer::new(), rng: Rng(seed | 1), was_down: false };
        loop {
            let (enabled, hotkey, hold) = {
                let c = e.cfg.lock().unwrap();
                (c.enabled, c.hotkey, c.hold)
            };
            if !enabled {
                e.was_down = false;
                std::thread::sleep(Duration::from_millis(250));
                continue;
            }
            let pressed = down(hotkey);
            let edge = pressed && !e.was_down;
            e.was_down = pressed;
            let go = if hold { pressed } else { edge };
            if !go || locked() {
                std::thread::sleep(POLL);
                continue;
            }

            let c = e.cfg.lock().unwrap().clone();
            CLICKS.store(0, Ordering::Relaxed);
            RUNNING.store(true, Ordering::Relaxed);
            on_change(true, &c);
            e.run(&c);
            let mut up = let_go();
            RUNNING.store(false, Ordering::Relaxed);
            on_change(false, &c);
            while !up {
                std::thread::sleep(Duration::from_millis(250));
                up = let_go();
            }
            // after a toggle-stop, wait for the key to be released so it does not start again at once
            while down(c.hotkey) {
                std::thread::sleep(POLL);
            }
            e.was_down = false;
        }
    });
}

struct Engine {
    cfg: Arc<Mutex<Config>>,
    timer: Timer,
    rng: Rng,
    was_down: bool,
}

impl Engine {
    /// The hotkey, Ctrl+Alt+Esc, the switch, a locked screen or the end of Wispmouse.
    fn stop(&mut self, c: &Config) -> bool {
        let p = down(c.hotkey);
        let stop = if c.hold { !p } else { p && !self.was_down };
        self.was_down = p;
        stop || emergency() || locked() || QUIT.load(Ordering::SeqCst) || !self.cfg.lock().unwrap().enabled
    }

    /// Waits until `t`, asking `stop` at least every 10 ms. True = stop now.
    fn wait(&mut self, c: &Config, t: Instant) -> bool {
        loop {
            if self.stop(c) {
                return true;
            }
            let left = t.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            self.timer.sleep(left.min(POLL));
        }
    }

    /// Until something stops it. May leave a button down: the caller lets go.
    fn run(&mut self, c: &Config) {
        let plan = c.plan();
        if self.wait(c, Instant::now() + plan.delay) {
            return;
        }
        let begin = Instant::now();
        let end = (!plan.limit.is_zero()).then(|| begin + plan.limit);
        let over = || end.is_some_and(|e| e <= Instant::now());
        let mut next = begin;
        let mut n = 0;
        while !over() {
            let at = plan.points.get(n % plan.points.len().max(1)).copied();
            let mut step = POLL;
            if plan.keep {
                // once, as soon as it would not land on Wispmouse
                if *now_down() == 0 && !plan.on_own(at) {
                    move_to(at);
                    push(plan.code());
                    CLICKS.store(1, Ordering::Relaxed);
                }
            } else {
                step = at.filter(|p| p.wait_ms > 0).map_or(plan.period, |p| Duration::from_millis(p.wait_ms as u64));
                if plan.jitter_ms > 0 {
                    let j = Duration::from_millis(self.rng.next(plan.jitter_ms.saturating_mul(2)) as u64);
                    step = (step + j).saturating_sub(Duration::from_millis(plan.jitter_ms as u64)).max(Duration::from_millis(1));
                }
                if !plan.on_own(at) {
                    if self.click(c, &plan, at, plan.held(step)) {
                        return;
                    }
                    let count = CLICKS.fetch_add(1, Ordering::Relaxed) + 1;
                    if plan.repeat > 0 && count >= plan.repeat {
                        return;
                    }
                }
                n += 1;
            }
            next += step;
            let now = Instant::now();
            if next + Duration::from_secs(1) < now {
                next = now; // never fire a burst to catch up
            }
            if self.wait(c, end.map_or(next, |e| next.min(e))) {
                return;
            }
        }
    }

    /// One click, or two for a double-click, each down for `held`. True = stop now.
    fn click(&mut self, c: &Config, plan: &Plan, at: Option<Point>, held: Duration) -> bool {
        move_to(at);
        let code = plan.code();
        let times = 1 + plan.double as usize;
        if held.is_zero() {
            let both = [input(code, false), input(code, true)];
            send(&[both, both].concat()[..times * 2]);
            return false;
        }
        for i in 0..times {
            if i > 0 && self.wait(c, Instant::now() + held) {
                return true;
            }
            push(code);
            let stop = self.wait(c, Instant::now() + held);
            move_to(at); // the hand may have moved: that would be a drag
            let_go();
            if stop {
                return true;
            }
        }
        false
    }
}

fn move_to(at: Option<Point>) {
    if let Some(p) = at {
        unsafe { SetCursorPos(p.x, p.y) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_rules() {
        let d = Config::default;
        assert!(d().validate().is_ok());
        assert!(Config { interval_ms: 0, ..d() }.validate().is_err());
        assert!(Config { hotkey: VK_LBUTTON, ..d() }.validate().is_err());
        assert!(Config { hotkey: VK_MBUTTON, button: 2, ..d() }.validate().is_err());
        assert!(Config { hotkey: VK_MBUTTON, button: 0, ..d() }.validate().is_ok());
        assert!(Config { button: 3, ..d() }.validate().is_err());
        for (cps, ok) in [(0.0, true), (0.1, true), (1000.0, true), (0.05, false), (1001.0, false), (-1.0, false), (f64::NAN, false)] {
            assert_eq!(Config { cps, ..d() }.validate().is_ok(), ok, "{cps}");
        }
        // a key: not a mouse button, not Windows or Sleep, not the hotkey
        for (key, ok) in [(0x45, true), (4, false), (0x5B, false), (0x5F, false), (VK_F6, false), (0x1FF, false)] {
            assert_eq!(Config { key, ..d() }.validate().is_ok(), ok, "{key}");
        }
        // the middle button is free as the hotkey when a key is pressed instead of it
        assert!(Config { hotkey: VK_MBUTTON, button: 2, key: 0x45, advanced: Some(true), ..d() }.validate().is_ok());
        assert!(Config { hotkey: VK_MBUTTON, button: 2, key: 0x45, advanced: Some(false), ..d() }.validate().is_err());
    }

    /// Settings of 1.0.12 click exactly as before.
    #[test]
    fn old_settings_change_nothing() {
        let old = |s: &str| serde_json::from_str::<Config>(s).unwrap();
        let plain = old(r#"{"enabled":true,"hotkey":117,"hold":false,"interval_ms":33,"jitter_ms":0,"button":0,"double":false,"repeat":0,"fixed":null}"#);
        assert_eq!(plain.plan(), Plan { period: Duration::from_millis(33), ..Default::default() });
        assert!(!plain.advanced());
        let more = old(r#"{"enabled":true,"hotkey":117,"hold":true,"interval_ms":500,"jitter_ms":5,"button":1,"double":true,"repeat":7,"fixed":[10,-20]}"#);
        assert!(more.advanced());
        let want = Plan { period: Duration::from_millis(500), button: 1, jitter_ms: 5, double: true, repeat: 7, points: vec![Point { x: 10, y: -20, wait_ms: 0 }], ..Default::default() };
        assert_eq!(more.plan(), want);
    }

    #[test]
    fn simple_mode_ignores_the_advanced_settings() {
        let full = Config {
            cps: 20.0,
            advanced: Some(true),
            jitter_ms: 5,
            double: true,
            repeat: 3,
            points: vec![Point { x: 1, y: 2, wait_ms: 9 }],
            keep: true,
            delay_s: 3,
            limit_s: 60,
            ..Default::default()
        };
        assert_eq!(Config { advanced: Some(false), ..full.clone() }.plan(), Config { cps: 20.0, ..Default::default() }.plan());
        let p = full.plan();
        assert_eq!((p.period, p.points.len(), p.keep, p.delay, p.limit), (Duration::from_millis(50), 1, true, Duration::from_secs(3), Duration::from_secs(60)));
        // a key is pressed where the focus is, and never twice
        let key = Config { key: 0x45, ..full }.plan();
        assert!(key.points.is_empty() && !key.double && key.code() == 0x145);
    }

    #[test]
    fn a_long_press_never_slows_the_clicks() {
        let ms = Duration::from_millis;
        let p = Plan { press: ms(20), ..Default::default() };
        assert_eq!((p.held(ms(100)), p.held(ms(10)), p.held(ms(4)), p.held(ms(3))), (ms(20), ms(5), ms(2), Duration::ZERO));
        assert_eq!(Plan { double: true, ..p.clone() }.held(ms(40)), ms(10));
        assert_eq!(Plan::default().held(ms(100)), Duration::ZERO);
    }

    /// Nothing goes down once Wispmouse closes, and the autoclicker works again when it stays open after all.
    #[test]
    fn closing_presses_nothing() {
        quit();
        push(0x187); // F24, a key nothing uses
        assert_eq!(*now_down(), 0);
        stay();
        assert!(!QUIT.load(Ordering::SeqCst));
    }

    /// Really presses F24, a key nothing uses, and watches it from outside: right number, right length, right speed, and
    /// never left down. Needs an unlocked screen: `cargo test real_presses -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_presses() {
        const F24: u16 = 0x87;
        let run = |c: Config| {
            let c = Config { enabled: true, hotkey: 0x86, key: F24, advanced: Some(true), ..c };
            c.validate().unwrap();
            CLICKS.store(0, Ordering::Relaxed);
            let done = Arc::new(AtomicBool::new(false));
            let seen = std::thread::spawn({
                let done = done.clone();
                move || {
                    let (mut presses, mut since) = (Vec::new(), None);
                    while !done.load(Ordering::Relaxed) || since.is_some() {
                        match (down(F24), since) {
                            (true, None) => since = Some(Instant::now()),
                            (false, Some(t)) => {
                                presses.push((Instant::now() - t).as_millis());
                                since = None;
                            }
                            _ => {}
                        }
                        std::hint::spin_loop();
                    }
                    presses
                }
            });
            let t = Instant::now();
            Engine { cfg: Arc::new(Mutex::new(c.clone())), timer: Timer::new(), rng: Rng(7), was_down: false }.run(&c);
            let took = t.elapsed().as_millis();
            assert!(let_go());
            std::thread::sleep(POLL);
            assert!(!down(F24), "left down");
            done.store(true, Ordering::Relaxed);
            let p = seen.join().unwrap();
            println!("took {took} ms, counted {}, saw {} presses, {:?}..{:?} ms long", CLICKS.load(Ordering::Relaxed), p.len(), p.iter().min(), p.iter().max());
            (took, CLICKS.load(Ordering::Relaxed), p)
        };
        // 50 a second, 10 ms each, 40 of them: the last one starts after 780 ms
        let (took, n, p) = run(Config { cps: 50.0, press_ms: 10, repeat: 40, ..Default::default() });
        assert!((780..900).contains(&took) && n == 40 && p.len() == 40 && p.iter().all(|ms| (9..20).contains(ms)));
        // for a second each: a press longer than the gap gets shorter instead of slowing it down
        for cps in [200, 250, 500] {
            let (took, n, _) = run(Config { cps: cps as f64, press_ms: 20, limit_s: 1, ..Default::default() });
            assert!((1000..1050).contains(&took) && (cps * 97 / 100..=cps + 1).contains(&n), "{cps}");
        }
        // starts after a second, stays down for a second
        let (took, n, p) = run(Config { keep: true, delay_s: 1, limit_s: 1, ..Default::default() });
        assert!((2000..2100).contains(&took) && n == 1 && p.len() == 1 && (980..1100).contains(&p[0]));
    }

    #[test]
    fn keys_have_names() {
        assert_eq!([key_name(VK_F6), key_name(0x45), key_name(0x70)], ["F6", "E", "F1"]);
        assert!(!key_name(0x25).is_empty() && !key_name(0x20).is_empty() && !key_name(5).is_empty());
    }
}
