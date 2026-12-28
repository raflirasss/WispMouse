//! Macros played by this PC instead of the mouse: for mice without a macro memory, and for a mouse whose own keyboard
//! Windows does not run. A key or a middle / side mouse button starts one, the keys and clicks go out through `SendInput`.
//! Nothing is sent to the mouse. Off until the user switches it on.
//!
//! Keyboard triggers are read with `GetAsyncKeyState`, as the autoclicker does, and keep their own function. A mouse
//! button must not go back a page as well, so its press is held back by a low-level mouse hook. That hook sees every
//! movement, so it only exists while a mouse button is a trigger and macros may play at all (`Front::rest`).

use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{mpsc, Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::Foundation::{LPARAM, LRESULT, POINT, WPARAM};
use windows_sys::Win32::System::Threading::{GetCurrentThread, GetCurrentThreadId, SetThreadPriority, THREAD_PRIORITY_HIGHEST};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, GetAncestor, GetCursorPos, GetForegroundWindow, GetMessageW, PeekMessageW, PostThreadMessageW, SetWindowsHookExW,
    UnhookWindowsHookEx, WindowFromPoint, GA_ROOT, HC_ACTION, LLMHF_INJECTED, MSG, MSLLHOOKSTRUCT, PM_NOREMOVE, WH_MOUSE_LL,
    WM_MBUTTONDOWN, WM_MBUTTONUP, WM_QUIT, WM_XBUTTONDOWN, WM_XBUTTONUP,
};

use crate::autoclick::{self, down, emergency, is_own};
use crate::driver::dell::pc::{inputs, key_vk, Input, Sink, Windows};
use crate::protocol::{macro_event_ok, MacroEvent, MacroKind, MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE};
use crate::winutil;

pub const SLOTS: usize = 10;
pub const MAX_EVENTS: usize = 500;
/// ms
pub const MAX_DELAY: u16 = 60_000;
/// Shortest wait after an event, so that a repeating macro never floods the PC.
const MIN_DELAY: u16 = 2;
const POLL: Duration = Duration::from_millis(5);

/// Games that forbid macros or watch for them: nothing plays and no button is held back while one is in front.
pub const REST_IN: [&str; 8] = [
    "valorant-win64-shipping.exe",
    "valorant.exe",
    "cs2.exe",
    "fortniteclient-win64-shipping.exe",
    "r5apex.exe",
    "r5apex_dx12.exe",
    "tslgame.exe",
    "rainbowsix.exe",
];

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct PcMacro {
    pub name: String,
    pub events: Vec<MacroEvent>,
    /// What starts it: a virtual-key code (4 middle, 5 back, 6 forward mouse button), 0 = nothing yet.
    #[serde(default)]
    pub hotkey: u16,
    /// protocol::MACRO_MODE_COUNT, _HOLD or _TOGGLE
    #[serde(default)]
    pub mode: u8,
    /// How often per press (MACRO_MODE_COUNT).
    #[serde(default)]
    pub count: u8,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Config {
    pub enabled: bool,
    pub list: Vec<Option<PcMacro>>,
}

/// Bit of a mouse button in `HELD` and the others, None = a key.
fn mouse_bit(vk: u16) -> Option<u8> {
    matches!(vk, 4..=6).then(|| 1 << (vk - 4))
}

fn hotkey_ok(vk: u16) -> bool {
    // not left / right click, Esc, Ctrl, Shift, Alt, the Windows keys or Sleep
    mouse_bit(vk).is_some() || (8..=0xFE).contains(&vk) && !matches!(vk, 0x10..=0x12 | 0x1B | 0x5B | 0x5C | 0x5F | 0xA0..=0xA5)
}

impl Config {
    pub fn validate(&self) -> Result<(), String> {
        if self.list.len() > SLOTS {
            return Err(format!("maksimal {SLOTS} macro"));
        }
        for (i, m) in self.list.iter().enumerate() {
            let Some(m) = m else { continue };
            if !(1..=MAX_EVENTS).contains(&m.events.len()) {
                return Err(format!("macro \"{}\" harus berisi 1–{MAX_EVENTS} event", m.name));
            }
            if !m.events.iter().all(|e| macro_event_ok(e) && !input_of(e.kind, e.code, false).is_empty()) {
                return Err(format!("macro \"{}\" berisi tombol yang tidak dikenal", m.name));
            }
            if m.events.iter().any(|e| e.delay > MAX_DELAY) {
                return Err(format!("jeda di macro \"{}\" maksimal {MAX_DELAY} ms", m.name));
            }
            if ![MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE].contains(&m.mode) {
                return Err("pengaturan tombol macro tidak valid".into());
            }
            if m.hotkey == 0 {
                continue;
            }
            if !hotkey_ok(m.hotkey) {
                return Err(format!("pemicu macro \"{}\" tidak bisa dipakai. Pilih tombol lain.", m.name));
            }
            // a mouse button is fine: the hook tells its own clicks from the hand's
            if m.events.iter().any(|e| e.kind == MacroKind::Key && key_vk(e.code).is_some_and(|(vk, _)| vk == m.hotkey)) {
                return Err(format!("macro \"{}\" menekan pemicunya sendiri. Pilih pemicu lain.", m.name));
            }
            if let Some(o) = self.list[..i].iter().flatten().find(|o| o.hotkey == m.hotkey) {
                return Err(format!("pemicu macro \"{}\" sudah dipakai macro \"{}\"", m.name, o.name));
            }
        }
        Ok(())
    }

    /// Both listen for the same key.
    pub fn clash(&self, auto: &autoclick::Config) -> Result<(), String> {
        match self.list.iter().flatten().find(|m| m.hotkey == auto.hotkey && m.hotkey != 0) {
            Some(m) if self.enabled && auto.enabled => Err(format!("pemicu macro \"{}\" sama dengan hotkey autoclicker. Pilih tombol lain.", m.name)),
            _ => Ok(()),
        }
    }

    fn triggers(&self) -> impl Iterator<Item = &PcMacro> {
        self.list.iter().flatten().filter(|m| self.enabled && m.hotkey != 0)
    }
}

static CFG: LazyLock<Mutex<Arc<Config>>> = LazyLock::new(Default::default);

fn current() -> Arc<Config> {
    CFG.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// New settings, at work at once: a macro that is playing stops.
pub fn configure(cfg: Config) {
    *CFG.lock().unwrap_or_else(|e| e.into_inner()) = Arc::new(cfg);
}

// ---------------------------------------------------------------- what goes to Windows

fn input_of(kind: MacroKind, code: u8, up: bool) -> Vec<Input> {
    match kind {
        MacroKind::Key => key_vk(code).map_or(vec![], |(vk, ext)| vec![Input::Key(vk, up, ext)]),
        MacroKind::Mouse => inputs(&[0x20, code, 0, 0], up),
    }
}

/// What the macro has down right now.
#[derive(Default)]
struct Keys {
    down: Vec<(MacroKind, u8)>,
    /// Wispmouse closes: nothing goes down any more.
    quit: bool,
}

impl Keys {
    fn event(&mut self, e: &MacroEvent, sink: &mut impl Sink) {
        let key = (e.kind, e.code);
        if e.down && self.quit {
            return;
        }
        let sent = sink.send(&input_of(e.kind, e.code, !e.down));
        if e.down && !self.down.contains(&key) {
            self.down.push(key);
        } else if !e.down && sent {
            self.down.retain(|k| *k != key);
        }
    }

    /// Lets go of what is still down. False = Windows did not take it (the screen is locked): try again.
    fn let_go(&mut self, sink: &mut impl Sink) -> bool {
        while let Some(&(kind, code)) = self.down.last() {
            if !sink.send(&input_of(kind, code, true)) {
                return false;
            }
            self.down.pop();
        }
        true
    }
}

/// Locked while something is sent, so `quit` never comes in between.
static KEYS: Mutex<Keys> = Mutex::new(Keys { down: Vec::new(), quit: false });

fn keys() -> MutexGuard<'static, Keys> {
    KEYS.lock().unwrap_or_else(|e| e.into_inner())
}

/// Wispmouse closes: no key may stay down after it.
pub fn quit() {
    let mut k = keys();
    k.quit = true;
    k.let_go(&mut Windows);
}

/// It stays open after all: the installer of an update did not start.
pub fn stay() {
    keys().quit = false;
}

// ---------------------------------------------------------------- mouse buttons, held back

/// Buttons whose press belongs to a macro now (`mouse_bit`).
static SWALLOW: AtomicU8 = AtomicU8::new(0);
/// Held-back buttons that are down.
static HELD: AtomicU8 = AtomicU8::new(0);
/// Held-back buttons pressed since the engine looked last, so that a very short press counts too.
static PRESSED: AtomicU8 = AtomicU8::new(0);

/// A button event of the hand. True = hold it back. A release goes the way its press went, whatever changed meanwhile.
fn hold_back(bit: u8, is_down: bool) -> bool {
    if !is_down {
        return HELD.fetch_and(!bit, Ordering::SeqCst) & bit != 0;
    }
    if SWALLOW.load(Ordering::SeqCst) & bit == 0 {
        return false;
    }
    HELD.fetch_or(bit, Ordering::SeqCst);
    PRESSED.fetch_or(bit, Ordering::SeqCst);
    true
}

/// (bit, down) of a hook message about the middle or a side button.
fn button_of(msg: u32, data: u32) -> Option<(u8, bool)> {
    match msg {
        WM_MBUTTONDOWN => Some((1, true)),
        WM_MBUTTONUP => Some((1, false)),
        WM_XBUTTONDOWN | WM_XBUTTONUP => match data >> 16 {
            1 => Some((2, msg == WM_XBUTTONDOWN)),
            2 => Some((4, msg == WM_XBUTTONDOWN)),
            _ => None,
        },
        _ => None,
    }
}

unsafe extern "system" fn on_mouse(code: i32, msg: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // movement ends here: `button_of` looks at the message number only
        if let WM_MBUTTONDOWN | WM_MBUTTONUP | WM_XBUTTONDOWN | WM_XBUTTONUP = msg as u32 {
            let m = &*(lp as *const MSLLHOOKSTRUCT);
            // clicks sent by a program (the macro's own as well) are left alone
            if m.flags & LLMHF_INJECTED == 0 && button_of(msg as u32, m.mouseData).is_some_and(|(bit, down)| hold_back(bit, down)) {
                return 1;
            }
        }
    }
    CallNextHookEx(std::ptr::null_mut(), code, msg, lp)
}

/// The hook lives on a thread of its own that does nothing else, so mouse movement never waits for anything.
#[derive(Default)]
struct Hook(Option<(u32, std::thread::JoinHandle<()>)>);

impl Hook {
    /// Hold back exactly the buttons in `mask`.
    fn want(&mut self, mask: u8) {
        SWALLOW.store(mask, Ordering::SeqCst);
        let need = mask != 0 || HELD.load(Ordering::SeqCst) != 0; // still has to hold back a release
        if need && self.0.is_none() {
            let (tx, rx) = mpsc::channel();
            let thread = std::thread::Builder::new().name("pcmacro-hook".into()).spawn(move || hook_loop(tx));
            self.0 = thread.ok().and_then(|t| Some((rx.recv().ok()?, t)));
        } else if !need {
            if let Some((id, t)) = self.0.take() {
                unsafe { PostThreadMessageW(id, WM_QUIT, 0, 0) };
                let _ = t.join();
            }
        }
    }
}

fn hook_loop(ready: mpsc::Sender<u32>) {
    unsafe {
        let mut m: MSG = std::mem::zeroed();
        PeekMessageW(&mut m, std::ptr::null_mut(), 0, 0, PM_NOREMOVE); // makes the queue WM_QUIT goes to
        SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_HIGHEST);
        let hook = SetWindowsHookExW(WH_MOUSE_LL, Some(on_mouse), std::ptr::null_mut(), 0);
        let _ = ready.send(GetCurrentThreadId());
        while GetMessageW(&mut m, std::ptr::null_mut(), 0, 0) > 0 {}
        if !hook.is_null() {
            UnhookWindowsHookEx(hook);
        }
    }
}

// ---------------------------------------------------------------- when macros rest

/// The window in front.
#[derive(Default)]
struct Front {
    window: isize,
    rest: bool,
    gone: Option<Instant>,
}

impl Front {
    /// Nothing may play: Wispmouse itself is in front (its settings, or a macro being recorded), or a game of `REST_IN`,
    /// or a program Windows does not name, or nothing at all: a locked screen. Between two windows there is none for a
    /// moment too, and a macro with Alt+Tab goes on over that.
    fn rest(&mut self) -> bool {
        let h = unsafe { GetForegroundWindow() };
        if h.is_null() {
            return self.gone.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(500) || self.rest;
        }
        self.gone = None;
        if h as isize != self.window {
            self.window = h as isize;
            self.rest = is_own(h) || winutil::exe_of_window(h).is_none_or(|e| rests_in(&e));
        }
        self.rest
    }
}

fn rests_in(exe: &str) -> bool {
    REST_IN.contains(&exe.to_lowercase().as_str())
}

// ---------------------------------------------------------------- playing

/// What a playing macro sees of the PC. A made-up one in the tests.
trait World {
    /// False = this would land on Wispmouse: stop.
    fn event(&mut self, e: &MacroEvent) -> bool;
    fn let_go(&mut self);
    /// The trigger is down.
    fn held(&mut self) -> bool;
    /// The trigger was pressed since this was asked last.
    fn again(&mut self) -> bool;
    /// Stop whatever the macro is set to.
    fn stopped(&mut self) -> bool;
    fn now(&self) -> Instant;
    fn sleep(&mut self, d: Duration);
}

fn play(w: &mut impl World, m: &PcMacro) {
    run(w, m);
    w.let_go();
}

/// May leave keys down: `play` lets go.
fn run(w: &mut impl World, m: &PcMacro) {
    let mut n = 0u32;
    loop {
        for e in &m.events {
            if over(w, m) || !w.event(e) {
                return;
            }
            let next = w.now() + Duration::from_millis(e.delay.max(MIN_DELAY) as u64);
            loop {
                let left = next.saturating_duration_since(w.now());
                if left.is_zero() {
                    break;
                }
                w.sleep(left.min(POLL));
                if over(w, m) {
                    return;
                }
            }
        }
        n += 1;
        if m.mode == MACRO_MODE_COUNT && n >= m.count.max(1) as u32 {
            return;
        }
    }
}

fn over(w: &mut impl World, m: &PcMacro) -> bool {
    w.stopped()
        || match m.mode {
            MACRO_MODE_HOLD => !w.held(),
            MACRO_MODE_COUNT if m.count <= 1 => false, // a second tap does not cut the first one short
            _ => w.again(),
        }
}

/// The real one.
struct Pc {
    cfg: Arc<Config>,
    front: Front,
    hook: Hook,
    /// Trigger of the macro that plays.
    hotkey: u16,
    /// Trigger keys that were down at the last look.
    was: Vec<u16>,
}

impl Pc {
    fn is_held(vk: u16) -> bool {
        mouse_bit(vk).map_or_else(|| down(vk), |b| HELD.load(Ordering::SeqCst) & b != 0)
    }

    fn pressed(&mut self, vk: u16) -> bool {
        if let Some(b) = mouse_bit(vk) {
            return PRESSED.fetch_and(!b, Ordering::SeqCst) & b != 0;
        }
        let (now, before) = (down(vk), self.was.contains(&vk));
        if now && !before {
            self.was.push(vk);
        } else if !now {
            self.was.retain(|k| *k != vk);
        }
        now && !before
    }

    /// What is down now, or was pressed until now, starts nothing.
    fn forget(&mut self) {
        PRESSED.store(0, Ordering::SeqCst);
        self.was = self.cfg.triggers().map(|m| m.hotkey).filter(|&vk| mouse_bit(vk).is_none() && down(vk)).collect();
    }

    /// One look at the triggers. Returns how long to wait until the next.
    fn turn(&mut self, on_toggle: &impl Fn(&str, bool)) -> Duration {
        self.cfg = current();
        let cfg = self.cfg.clone();
        let armed = cfg.triggers().next().is_some();
        if !armed || self.front.rest() || keys().quit {
            self.hook.want(0);
            self.forget();
            return Duration::from_millis(if armed { 30 } else { 250 });
        }
        self.hook.want(cfg.triggers().filter_map(|m| mouse_bit(m.hotkey)).fold(0, |a, b| a | b));
        let mut hit = None;
        for m in cfg.triggers() {
            if self.pressed(m.hotkey) && hit.is_none() {
                hit = Some(m);
            }
        }
        if let Some(m) = hit {
            self.hotkey = m.hotkey;
            // playing on by itself must never go unnoticed
            let toggle = m.mode == MACRO_MODE_TOGGLE;
            if toggle {
                on_toggle(&m.name, true);
            }
            play(self, m);
            if toggle {
                on_toggle(&m.name, false);
            }
            self.forget();
        }
        POLL
    }
}

impl World for Pc {
    fn event(&mut self, e: &MacroEvent) -> bool {
        if e.kind == MacroKind::Mouse && e.down {
            let mut p = POINT { x: 0, y: 0 };
            // the page is a child window of WebView2's process: ask the window it sits in
            if unsafe { GetCursorPos(&mut p) != 0 && is_own(GetAncestor(WindowFromPoint(p), GA_ROOT)) } {
                return false;
            }
        }
        keys().event(e, &mut Windows);
        true
    }
    fn let_go(&mut self) {
        loop {
            let up = keys().let_go(&mut Windows);
            if up {
                return;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
    }
    fn held(&mut self) -> bool {
        Self::is_held(self.hotkey)
    }
    fn again(&mut self) -> bool {
        self.pressed(self.hotkey)
    }
    fn stopped(&mut self) -> bool {
        emergency() || self.front.rest() || keys().quit || !Arc::ptr_eq(&self.cfg, &current())
    }
    fn now(&self) -> Instant {
        Instant::now()
    }
    fn sleep(&mut self, d: Duration) {
        std::thread::sleep(d);
    }
}

/// `on_toggle(name, playing)`: a macro that repeats until its trigger is pressed again started or stopped.
pub fn start(cfg: Config, on_toggle: impl Fn(&str, bool) + Send + 'static) {
    configure(cfg);
    let _ = std::thread::Builder::new().name("pcmacro".into()).spawn(move || {
        let mut pc = Pc { cfg: current(), front: Front::default(), hook: Hook::default(), hotkey: 0, was: Vec::new() };
        loop {
            let wait = pc.turn(&on_toggle);
            std::thread::sleep(wait);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: u8 = 4; // HID usage of the A key
    const CTRL: u8 = 224;

    fn key(code: u8, down: bool, delay: u16) -> MacroEvent {
        MacroEvent { kind: MacroKind::Key, code, down, delay }
    }
    fn mac(events: Vec<MacroEvent>) -> PcMacro {
        PcMacro { name: "m".into(), events, hotkey: 0x77, mode: MACRO_MODE_COUNT, count: 1 }
    }
    fn tap() -> Vec<MacroEvent> {
        vec![key(A, true, 20), key(A, false, 30)]
    }
    fn cfg(list: Vec<PcMacro>) -> Config {
        Config { enabled: true, list: list.into_iter().map(Some).collect() }
    }

    #[derive(Default)]
    struct List(Vec<Input>, bool);
    impl Sink for List {
        fn send(&mut self, v: &[Input]) -> bool {
            if !self.1 {
                self.0.extend(v);
            }
            !self.1
        }
    }

    /// A PC with its own clock: what goes out, and at which ms.
    struct Fake {
        start: Instant,
        at: u64,
        keys: Keys,
        sink: List,
        seen: Vec<(u64, u8, bool)>,
        /// ms at which: the trigger is let go, is pressed again, everything stops
        up: u64,
        again: Option<u64>,
        stop: u64,
    }
    impl Fake {
        fn new() -> Self {
            Fake { start: Instant::now(), at: 0, keys: Keys::default(), sink: List::default(), seen: vec![], up: u64::MAX, again: None, stop: u64::MAX }
        }
    }
    impl World for Fake {
        fn event(&mut self, e: &MacroEvent) -> bool {
            self.seen.push((self.at, e.code, e.down));
            self.keys.event(e, &mut self.sink);
            true
        }
        fn let_go(&mut self) {
            assert!(self.keys.let_go(&mut self.sink));
        }
        fn held(&mut self) -> bool {
            self.at < self.up
        }
        fn again(&mut self) -> bool {
            self.again.take_if(|t| *t <= self.at).is_some()
        }
        fn stopped(&mut self) -> bool {
            self.at >= self.stop
        }
        fn now(&self) -> Instant {
            self.start + Duration::from_millis(self.at)
        }
        fn sleep(&mut self, d: Duration) {
            self.at += d.as_millis() as u64;
        }
    }

    #[test]
    fn plays_in_order_and_on_time() {
        let mut w = Fake::new();
        play(&mut w, &mac(vec![key(CTRL, true, 20), key(A, true, 15), key(A, false, 0), key(CTRL, false, 80)]));
        assert_eq!(w.seen, [(0, CTRL, true), (20, A, true), (35, A, false), (37, CTRL, false)]);
        assert_eq!(w.sink.0, [Input::Key(0xA2, false, false), Input::Key(0x41, false, false), Input::Key(0x41, true, false), Input::Key(0xA2, true, false)]);
        // three times, 50 ms each
        let mut w = Fake::new();
        play(&mut w, &PcMacro { count: 3, ..mac(tap()) });
        assert_eq!(w.seen.iter().map(|e| e.0).collect::<Vec<_>>(), [0, 20, 50, 70, 100, 120]);
        // old data without a count plays once
        let mut w = Fake::new();
        play(&mut w, &PcMacro { count: 0, ..mac(tap()) });
        assert_eq!(w.seen.len(), 2);
    }

    #[test]
    fn stops_when_it_should_and_leaves_nothing_down() {
        let run = |mode: u8, count: u8, up: u64, again: Option<u64>, stop: u64| {
            let mut w = Fake { up, again, stop, ..Fake::new() };
            play(&mut w, &PcMacro { mode, count, ..mac(tap()) });
            let downs = w.sink.0.iter().filter(|i| matches!(i, Input::Key(_, false, _))).count();
            assert_eq!(w.sink.0.len(), downs * 2, "every press was let go");
            assert!(w.keys.down.is_empty());
            (w.at, downs)
        };
        let never = u64::MAX;
        // held: ends in the middle of a press
        assert_eq!(run(MACRO_MODE_HOLD, 0, 110, None, never), (110, 3));
        // toggle: until pressed again
        assert_eq!(run(MACRO_MODE_TOGGLE, 0, never, Some(210), never), (210, 5));
        // several times: pressed again stops it, but one single play is never cut short
        assert_eq!(run(MACRO_MODE_COUNT, 200, never, Some(60), never), (60, 2));
        assert_eq!(run(MACRO_MODE_COUNT, 1, never, Some(10), never), (50, 1));
        // Ctrl+Alt+Esc, another window in front, the switch: always
        for mode in [MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE] {
            assert_eq!(run(mode, 1, never, None, 10), (10, 1));
        }
        assert_eq!(run(MACRO_MODE_TOGGLE, 0, never, None, 0), (0, 0));
    }

    #[test]
    fn keys_that_windows_refuses_stay_on_the_list() {
        let mut k = Keys::default();
        let mut s = List::default();
        k.event(&key(CTRL, true, 0), &mut s);
        k.event(&key(A, true, 0), &mut s);
        k.event(&key(A, true, 0), &mut s);
        s.1 = true; // locked
        k.event(&key(A, false, 0), &mut s);
        assert!(!k.let_go(&mut s) && k.down.len() == 2);
        s.1 = false;
        s.0.clear();
        assert!(k.let_go(&mut s) && k.down.is_empty());
        assert_eq!(s.0, [Input::Key(0x41, true, false), Input::Key(0xA2, true, false)], "last one first");
        // Wispmouse closes: nothing new goes down
        k.quit = true;
        s.0.clear();
        k.event(&key(A, true, 0), &mut s);
        assert!(s.0.is_empty() && k.down.is_empty());
    }

    #[test]
    fn rules() {
        let ok = |c: Config| c.validate();
        assert!(ok(Config::default()).is_ok() && ok(cfg(vec![mac(tap())])).is_ok());
        assert!(ok(cfg(vec![mac(vec![])])).unwrap_err().contains("1–500"));
        assert!(ok(cfg(vec![mac(vec![key(A, true, 1); 501])])).is_err());
        assert!(ok(cfg(vec![mac(tap()); 11])).unwrap_err().contains("maksimal 10"));
        assert!(ok(cfg(vec![mac(vec![key(A, true, MAX_DELAY)])])).is_ok() && ok(cfg(vec![mac(vec![key(A, true, MAX_DELAY + 1)])])).is_err());
        // a key Windows has no code for (HID 0x67, keypad =)
        assert!(ok(cfg(vec![mac(vec![key(0x67, true, 1)])])).unwrap_err().contains("tidak dikenal"));
        assert!(ok(cfg(vec![PcMacro { mode: 4, ..mac(tap()) }])).is_err());
        for (hotkey, fine) in [(0, true), (1, false), (2, false), (4, true), (5, true), (6, true), (0x10, false), (0x1B, false), (0x5B, false), (0x77, true), (0xA2, false), (0x1FF, false)] {
            assert_eq!(ok(cfg(vec![PcMacro { hotkey, ..mac(tap()) }])).is_ok(), fine, "{hotkey:#x}");
        }
        // its own trigger, and one that is taken; without a trigger there is nothing to share
        assert!(ok(cfg(vec![PcMacro { hotkey: 0x41, ..mac(tap()) }])).unwrap_err().contains("pemicunya sendiri"));
        assert!(ok(cfg(vec![mac(tap()), PcMacro { name: "x".into(), ..mac(tap()) }])).unwrap_err().contains("sudah dipakai macro \"m\""));
        assert!(ok(cfg(vec![PcMacro { hotkey: 0, ..mac(tap()) }; 2])).is_ok());
        // the middle button may click the middle button
        let click = |down| MacroEvent { kind: MacroKind::Mouse, code: 4, down, delay: 20 };
        assert!(ok(cfg(vec![PcMacro { hotkey: 4, ..mac(vec![click(true), click(false)]) }])).is_ok());

        let auto = autoclick::Config { enabled: true, hotkey: 0x77, ..Default::default() };
        let c = cfg(vec![mac(tap())]);
        assert!(c.clash(&auto).unwrap_err().contains("autoclicker"));
        assert!(c.clash(&autoclick::Config { enabled: false, ..auto.clone() }).is_ok());
        assert!(Config { enabled: false, ..c }.clash(&auto).is_ok());
    }

    #[test]
    fn games_with_anti_cheat_are_left_alone() {
        assert!(rests_in("VALORANT-Win64-Shipping.exe") && rests_in("cs2.exe") && !rests_in("notepad.exe"));
        assert!(REST_IN.iter().all(|e| *e == e.to_lowercase()));
    }

    /// The one test of the shared button state: a release always goes the way its press went.
    #[test]
    fn mouse_buttons_are_held_back() {
        let held = || HELD.load(Ordering::SeqCst);
        assert!(!hold_back(2, true) && !hold_back(2, false), "not a trigger");
        // pressed before it became one: Windows saw the press, so it gets the release
        hold_back(2, true);
        SWALLOW.store(2, Ordering::SeqCst);
        assert!(!hold_back(2, false));
        // a very short press still counts, once
        assert!(hold_back(2, true) && hold_back(2, false) && held() == 0);
        assert_eq!(PRESSED.swap(0, Ordering::SeqCst), 2);
        // no longer a trigger while it is down
        assert!(hold_back(2, true) && held() == 2 && !hold_back(4, true));
        SWALLOW.store(0, Ordering::SeqCst);
        assert!(hold_back(2, false) && held() == 0);
        PRESSED.store(0, Ordering::SeqCst);

        assert_eq!(button_of(WM_MBUTTONDOWN, 0), Some((1, true)));
        assert_eq!((button_of(WM_XBUTTONDOWN, 1 << 16), button_of(WM_XBUTTONUP, 2 << 16)), (Some((2, true)), Some((4, false))));
        assert_eq!((button_of(0x200, 0), button_of(0x201, 0)), (None, None), "movement and left click");
        assert_eq!([4, 5, 6, 0x77].map(mouse_bit), [Some(1), Some(2), Some(4), None]);
    }

    /// Really plays F24 presses, a key nothing uses, started by F23, and reads them back from Windows. Needs an unlocked
    /// screen with another window in front: `cargo test pc_macro_for_real -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn pc_macro_for_real() {
        const F23: u16 = 0x86;
        const F24: u16 = 0x87;
        let events = vec![key(115, true, 60), key(115, false, 60)]; // HID F24
        let m = |mode, count| cfg(vec![PcMacro { hotkey: F23, mode, count, ..mac(events.clone()) }]);
        start(m(MACRO_MODE_COUNT, 3), |name, on| println!("{name}: {on}"));
        let press = |up| assert!(Windows.send(&[Input::Key(F23, up, false)]));
        let watch = |ms: u64| {
            let (mut n, mut was, t) = (0, false, Instant::now());
            while t.elapsed() < Duration::from_millis(ms) {
                let is = down(F24);
                n += (is && !was) as u32;
                was = is;
                std::thread::sleep(Duration::from_millis(1));
            }
            n
        };
        std::thread::sleep(Duration::from_millis(400));
        press(false);
        std::thread::sleep(Duration::from_millis(30));
        press(true);
        assert_eq!(watch(700), 3, "three times");
        configure(m(MACRO_MODE_HOLD, 0));
        std::thread::sleep(Duration::from_millis(100));
        press(false);
        assert!((3..=5).contains(&watch(480)), "while held");
        press(true);
        std::thread::sleep(Duration::from_millis(30));
        assert!(!down(F24) && watch(300) == 0, "stops when let go");
        configure(Config::default());
        // the hook comes and goes without holding anything up
        std::thread::sleep(Duration::from_millis(300));
        let (mut hook, t) = (Hook::default(), Instant::now());
        for _ in 0..5 {
            hook.want(2);
            assert!(hook.0.is_some());
            hook.want(0);
            assert!(hook.0.is_none());
        }
        assert!(t.elapsed() < Duration::from_secs(1), "{:?}", t.elapsed());
    }
}
