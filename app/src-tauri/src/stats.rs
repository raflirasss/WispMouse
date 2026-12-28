//! Clicks and distance of the supported mouse, per day (90 days) and per hour (31 days, for the 5 h / 24 h views),
//! from Windows Raw Input.
//!
//! Raw Input hands the app a *copy* of the mouse data; the app is not in the input path (unlike a
//! low-level mouse hook), so it cannot delay the cursor or clicks. Only supported mice (VID/PID from
//! the drivers, driver::is_supported_device_name) are counted; touchpads and other mice are ignored. Nothing leaves the PC.
//!
//! While a mouse report is recorded, `watch` also tells which mouse was pressed, for every mouse: that is how a mouse
//! no driver knows is found among the plugged-in devices. Only the button names, never where the pointer was.
//!
//! The mouse tests (mousetest.rs) read the messages of this thread too, while one runs.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use windows_sys::Win32::UI::Input::{
    GetRawInputData, GetRawInputDeviceInfoW, RegisterRawInputDevices, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER, RIDEV_INPUTSINK,
    RIDEV_REMOVE, RIDI_DEVICENAME, RID_INPUT, RIM_TYPEMOUSE,
};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW, PostMessageW, RegisterClassW, SetTimer, MSG, WM_APP,
    WM_ENDSESSION, WM_INPUT, WM_QUERYENDSESSION, WM_TIMER, WNDCLASSW,
};

use crate::mousetest;

const KEEP_DAYS: usize = 90;
const KEEP_HOURS: usize = 31 * 24;
const WM_REGISTER: u32 = WM_APP + 1;
/// Timer tick: refresh the date; every FLUSH_TICKS ticks write the file if something changed.
const TICK_MS: u32 = 60_000;
const FLUSH_TICKS: u32 = 5;

// usButtonFlags
const LEFT_DOWN: u16 = 0x0001;
const RIGHT_DOWN: u16 = 0x0004;
const MIDDLE_DOWN: u16 = 0x0010;
const BACK_DOWN: u16 = 0x0040;
const FORWARD_DOWN: u16 = 0x0100;
const SIDE_DOWN: u16 = BACK_DOWN | FORWARD_DOWN;
const WHEEL: u16 = 0x0400;
const TILT: u16 = 0x0800;
const MOUSE_MOVE_ABSOLUTE: u16 = 0x0001;

/// Active DPI of the mouse, kept up to date from the device state (distance = counts / DPI).
pub static DPI: AtomicU32 = AtomicU32::new(1600);

/// DPI of the active stage when the app knows it; None for active_stage 0 or dpi 0 (KEEP: a value the app cannot
/// show), so the distance keeps using the last known DPI.
pub fn known_dpi(s: &crate::protocol::Settings) -> Option<u32> {
    if s.active_stage == 0 {
        return None;
    }
    let d = *s.dpi.get(crate::device::State::stage_index(s))?;
    (d > 0).then_some(d as u32)
}
static HWND_RAW: AtomicIsize = AtomicIsize::new(0);

#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Day {
    pub date: String,
    pub left: u32,
    pub right: u32,
    pub middle: u32,
    pub side: u32,
    pub meters: f64,
}

/// One hour of use; `h` = Unix time / 3600 (the window turns it into local time).
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
pub struct Hour {
    pub h: u64,
    pub left: u32,
    pub right: u32,
    pub middle: u32,
    pub side: u32,
    pub meters: f64,
}

/// What one Raw Input message adds.
#[derive(Clone, Copy, Default)]
struct Delta {
    left: u32,
    right: u32,
    middle: u32,
    side: u32,
    meters: f64,
}

pub struct Stats {
    path: PathBuf,
    hours_path: PathBuf,
    days: Mutex<Vec<Day>>,
    hours: Mutex<Vec<Hour>>,
    dirty: AtomicBool,
}

impl Stats {
    pub fn load(path: PathBuf) -> Arc<Self> {
        let read = |p: &PathBuf| std::fs::read_to_string(p).ok();
        let days = read(&path).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        let hours_path = path.with_file_name("usage-hours.json");
        let hours = read(&hours_path).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        Arc::new(Stats { path, hours_path, days: Mutex::new(days), hours: Mutex::new(hours), dirty: AtomicBool::new(false) })
    }

    pub fn days(&self) -> Vec<Day> {
        self.days.lock().unwrap().clone()
    }

    pub fn hours(&self) -> Vec<Hour> {
        self.hours.lock().unwrap().clone()
    }

    /// Danger zone: forget the click / distance counts.
    pub fn clear(&self) {
        let mut d = self.days.lock().unwrap();
        d.clear();
        crate::prefs::save(&self.path, &*d);
        let mut h = self.hours.lock().unwrap();
        h.clear();
        crate::prefs::save(&self.hours_path, &*h);
    }

    pub fn save(&self) {
        if self.dirty.swap(false, Ordering::Relaxed) {
            crate::prefs::save(&self.path, &*self.days.lock().unwrap());
            crate::prefs::save(&self.hours_path, &*self.hours.lock().unwrap());
        }
    }

    fn add(&self, date: &str, hour: u64, x: Delta) {
        let mut days = self.days.lock().unwrap();
        if days.last().map(|d| d.date.as_str()) != Some(date) {
            days.push(Day { date: date.to_string(), ..Default::default() });
            let n = days.len();
            if n > KEEP_DAYS {
                days.drain(..n - KEEP_DAYS);
            }
        }
        let d = days.last_mut().unwrap();
        (d.left, d.right, d.middle, d.side, d.meters) = (d.left + x.left, d.right + x.right, d.middle + x.middle, d.side + x.side, d.meters + x.meters);
        drop(days);
        let mut hours = self.hours.lock().unwrap();
        if hours.last().map(|h| h.h) != Some(hour) {
            hours.push(Hour { h: hour, ..Default::default() });
            let n = hours.len();
            if n > KEEP_HOURS {
                hours.drain(..n - KEEP_HOURS);
            }
        }
        let h = hours.last_mut().unwrap();
        (h.left, h.right, h.middle, h.side, h.meters) = (h.left + x.left, h.right + x.right, h.middle + x.middle, h.side + x.side, h.meters + x.meters);
        self.dirty.store(true, Ordering::Relaxed);
    }
}

/// Days since 1970-01-01 for a `YYYY-MM-DD` date (civil calendar), and back. Used for "last week".
pub fn day_number(date: &str) -> Option<i64> {
    let mut it = date.split('-').map(|x| x.parse::<i64>().ok());
    let (y, m, d) = (it.next()??, it.next()??, it.next()??);
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((m + 9) % 12) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

pub fn date_of(days: i64) -> String {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    format!("{y:04}-{m:02}-{d:02}")
}

/// Clicks are counted (the user's setting).
static COUNT: AtomicBool = AtomicBool::new(false);

/// A pressed button, a wheel step or the first real movement of one mouse.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Press {
    /// "373B:10C9"; "" when Windows gives none (touchpad, remote session).
    pub id: String,
    /// "move", "left", "right", "middle", "back", "forward", "up", "down" (wheel) or "tilt"
    pub what: &'static str,
}

type OnPress = Box<dyn Fn(&Press) + Send>;
/// With the number of the recording it belongs to.
static WATCHER: Mutex<Option<(u32, OnPress)>> = Mutex::new(None);
static WATCHING: AtomicBool = AtomicBool::new(false);
/// This much movement (counts) is a mouse in a hand, not a bump of the desk.
const MOVED: u32 = 300;
/// Wheel steps in one direction this close together are one turn.
const TURN: Duration = Duration::from_millis(300);

/// Turn counting on or off (unregisters Raw Input when nobody needs it, so no messages arrive at all).
pub fn set_enabled(on: bool) {
    COUNT.store(on, Ordering::Relaxed);
    again();
}

/// Tells `f` what is pressed on any mouse, until `unwatch` or the `watch` of a newer recording. Works with counting off too.
pub fn watch(recording: u32, f: OnPress) {
    let mut w = WATCHER.lock().unwrap_or_else(|e| e.into_inner());
    if w.as_ref().is_some_and(|(newer, _)| *newer > recording) {
        return;
    }
    *w = Some((recording, f));
    WATCHING.store(true, Ordering::Relaxed);
    drop(w);
    again();
}

/// Ends the watch of this recording; that of a newer one goes on.
pub fn unwatch(recording: u32) {
    let mut w = WATCHER.lock().unwrap_or_else(|e| e.into_inner());
    if w.as_ref().is_none_or(|(of, _)| *of != recording) {
        return;
    }
    *w = None;
    WATCHING.store(false, Ordering::Relaxed);
    drop(w);
    again();
}

/// Somebody started or stopped listening: register again, or not at all when nobody is left.
pub fn again() {
    let h = window();
    if h != 0 {
        unsafe { PostMessageW(h as _, WM_REGISTER, 0, 0) };
    }
}

/// The hidden window of this module (0 = not there yet), for calls that want one of ours.
pub fn window() -> isize {
    HWND_RAW.load(Ordering::Relaxed)
}

/// What one message says was pressed.
fn pressed(flags: u16, data: i16) -> impl Iterator<Item = &'static str> {
    [
        (LEFT_DOWN, "left"),
        (RIGHT_DOWN, "right"),
        (MIDDLE_DOWN, "middle"),
        (BACK_DOWN, "back"),
        (FORWARD_DOWN, "forward"),
        (WHEEL, if data > 0 { "up" } else { "down" }),
        (TILT, "tilt"),
    ]
    .into_iter()
    .filter(move |(bit, _)| flags & bit != 0)
    .map(|(_, name)| name)
}

/// VID:PID in a Raw Input device name, also of a Bluetooth mouse ("VID&02046d_PID&b034": 02 = the kind of vendor id).
fn id_of(name: &str) -> String {
    let low = name.to_lowercase();
    let hex = |key: &str, skip: usize| {
        let i = low.find(key)? + key.len() + skip;
        low.get(i..i + 4).filter(|h| h.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    match (hex("vid_", 0).or_else(|| hex("vid&", 2)), hex("pid_", 0).or_else(|| hex("pid&", 0))) {
        (Some(v), Some(p)) => format!("{v}:{p}").to_uppercase(),
        _ => String::new(),
    }
}

/// One device while the window runs.
struct Seen {
    supported: bool,
    id: String,
    /// Movement since `watch` began, up to `MOVED`.
    moved: u32,
    turned: Option<(&'static str, Instant)>,
}

impl Seen {
    fn of(dev: isize) -> Seen {
        let name = device_name(dev);
        Seen { supported: crate::driver::is_supported_device_name(&name.to_ascii_uppercase()), id: id_of(&name), moved: 0, turned: None }
    }

    /// What of this message is news for the watcher.
    fn news(&mut self, flags: u16, data: i16, dx: i32, dy: i32, now: Instant) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.moved < MOVED {
            self.moved = self.moved.saturating_add(dx.unsigned_abs()).saturating_add(dy.unsigned_abs());
            if self.moved >= MOVED {
                out.push("move");
            }
        }
        for what in pressed(flags, data) {
            if matches!(what, "up" | "down" | "tilt") {
                let same = self.turned.is_some_and(|(w, t)| w == what && now.duration_since(t) < TURN);
                self.turned = Some((what, now));
                if same {
                    continue;
                }
            }
            out.push(what);
        }
        out
    }
}

/// Somebody wants the messages.
fn wanted() -> bool {
    COUNT.load(Ordering::Relaxed) || WATCHING.load(Ordering::Relaxed) || mousetest::running()
}

fn register(hwnd: isize, on: bool) {
    let rid = RAWINPUTDEVICE {
        usUsagePage: 0x01,
        usUsage: 0x02, // mouse
        dwFlags: if on { RIDEV_INPUTSINK } else { RIDEV_REMOVE },
        hwndTarget: if on { hwnd as _ } else { std::ptr::null_mut() },
    };
    unsafe { RegisterRawInputDevices(&rid, 1, std::mem::size_of::<RAWINPUTDEVICE>() as u32) };
}

/// Holds the device path, so it stays in here: only `id_of` leaves.
fn device_name(dev: isize) -> String {
    let mut len = 0u32;
    unsafe {
        GetRawInputDeviceInfoW(dev as _, RIDI_DEVICENAME, std::ptr::null_mut(), &mut len);
        let mut buf = vec![0u16; len as usize + 1];
        if GetRawInputDeviceInfoW(dev as _, RIDI_DEVICENAME, buf.as_mut_ptr().cast(), &mut len) == u32::MAX {
            return String::new();
        }
        String::from_utf16_lossy(&buf)
    }
}

static SHARED: OnceLock<Arc<Stats>> = OnceLock::new();

/// Windows asks every top-level window before logging off / shutting down: save then, so the
/// last minutes are not lost (the app may be killed before Tauri's own exit runs).
unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_QUERYENDSESSION || (msg == WM_ENDSESSION && wp != 0) {
        if let Some(s) = SHARED.get() {
            s.save();
        }
        if msg == WM_QUERYENDSESSION {
            return 1; // fine to end the session
        }
    }
    DefWindowProcW(h, msg, wp, lp)
}

pub fn start(stats: Arc<Stats>, enabled: bool) {
    let _ = SHARED.set(stats.clone());
    let _ = std::thread::Builder::new().name("raw-input".into()).spawn(move || unsafe {
        // a hidden top-level window (never shown): unlike a message-only window it gets the shutdown messages
        let class: Vec<u16> = "WispmouseRawInput\0".encode_utf16().collect();
        let hinst = GetModuleHandleW(std::ptr::null());
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst, lpszClassName: class.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return;
        }
        COUNT.store(enabled, Ordering::Relaxed);
        HWND_RAW.store(hwnd as isize, Ordering::Relaxed);
        register(hwnd as isize, wanted());
        SetTimer(hwnd, 1, TICK_MS, None);

        let mut date = crate::winutil::local_now().0;
        let mut ticks = 0u32;
        let mut seen: HashMap<isize, Seen> = HashMap::new();
        let mut msg: MSG = std::mem::zeroed();
        let mut raw: RAWINPUT = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            match msg.message {
                WM_INPUT => {
                    let mut size = std::mem::size_of::<RAWINPUT>() as u32;
                    let got = GetRawInputData(
                        msg.lParam as _,
                        RID_INPUT,
                        (&mut raw as *mut RAWINPUT).cast(),
                        &mut size,
                        std::mem::size_of::<RAWINPUTHEADER>() as u32,
                    );
                    if got != u32::MAX && raw.header.dwType == RIM_TYPEMOUSE {
                        let dev = raw.header.hDevice as isize;
                        let m = raw.data.mouse;
                        let flags = m.Anonymous.Anonymous.usButtonFlags;
                        let mouse = seen.entry(dev).or_insert_with(|| Seen::of(dev));
                        let data = m.Anonymous.Anonymous.usButtonData as i16;
                        let (dx, dy) = if m.usFlags & MOUSE_MOVE_ABSOLUTE == 0 { (m.lLastX, m.lLastY) } else { (0, 0) };
                        // wParam: 0 (RIM_INPUT) = every report, 1 (RIM_INPUTSINK) = the merged copy for the background
                        if dev != 0 && msg.wParam & 0xFF == 0 && !mouse.id.is_empty() && mousetest::running() {
                            mousetest::report(dev, &mouse.id, mouse.supported, (dx, dy), if flags & WHEEL != 0 { data } else { 0 });
                        }
                        // 0 = clicks made by a program, such as the autoclicker
                        if dev != 0 && WATCHING.load(Ordering::Relaxed) {
                            for what in mouse.news(flags, data, dx, dy, Instant::now()) {
                                if let Some((_, f)) = WATCHER.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
                                    f(&Press { id: mouse.id.clone(), what });
                                }
                            }
                        }
                        if mouse.supported && COUNT.load(Ordering::Relaxed) {
                            if flags != 0 || (dx, dy) != (0, 0) {
                                let dpi = DPI.load(Ordering::Relaxed).max(50) as f64;
                                let x = Delta {
                                    left: (flags & LEFT_DOWN != 0) as u32,
                                    right: (flags & RIGHT_DOWN != 0) as u32,
                                    middle: (flags & MIDDLE_DOWN != 0) as u32,
                                    side: (flags & SIDE_DOWN != 0) as u32,
                                    meters: (dx as f64).hypot(dy as f64) / dpi * 0.0254,
                                };
                                stats.add(&date, crate::history::now() / 3600, x);
                            }
                        }
                    }
                }
                WM_TIMER => {
                    date = crate::winutil::local_now().0;
                    ticks += 1;
                    if ticks % FLUSH_TICKS == 0 {
                        stats.save();
                    }
                }
                WM_REGISTER => {
                    register(hwnd as isize, wanted());
                    seen.clear(); // a watch starts from zero
                    stats.save();
                }
                _ => {}
            }
            DispatchMessageW(&msg);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_name_gives_only_its_ids() {
        assert_eq!(id_of(r"\\?\HID#VID_373B&PID_10C9&MI_00#7&1a2b3c&0&0000#{378de44c}"), "373B:10C9");
        assert_eq!(id_of(r"\\?\HID#{00001812-0000-1000-8000-00805f9b34fb}_Dev_VID&02046d_PID&b034_REV&0011_a1b2c3d4e5f6#9&1#{378de44c}"), "046D:B034");
        assert_eq!((id_of(r"\\?\ACPI#ELAN0001#4&1#{378de44c}"), id_of(""), id_of("vid_12")), (String::new(), String::new(), String::new()));
    }

    #[test]
    fn the_watcher_hears_each_press_and_one_movement() {
        let mut s = Seen { supported: false, id: String::new(), moved: 0, turned: None };
        let t = Instant::now();
        let ms = |n| t + Duration::from_millis(n);
        assert_eq!(s.news(LEFT_DOWN, 0, 0, 0, t), ["left"]);
        assert_eq!(s.news(0x0002, 0, 100, -100, t), [""; 0]); // released, moved a little
        assert_eq!(s.news(BACK_DOWN | RIGHT_DOWN, 0, -100, 0, t), ["move", "right", "back"]);
        assert_eq!(s.news(FORWARD_DOWN | MIDDLE_DOWN, 0, i32::MIN, i32::MAX, t), ["middle", "forward"]);
        // one turn of the wheel is many steps; the other way is news at once
        assert_eq!(s.news(WHEEL, 120, 0, 0, t), ["up"]);
        assert_eq!(s.news(WHEEL, 15, 0, 0, ms(200)), [""; 0]);
        assert_eq!(s.news(WHEEL, -120, 0, 0, ms(250)), ["down"]);
        assert_eq!(s.news(WHEEL, -120, 0, 0, ms(900)), ["down"]);
        assert_eq!(s.news(TILT, 120, 0, 0, ms(910)), ["tilt"]);
    }

    #[test]
    fn an_old_recording_does_not_end_the_watch_of_the_next_one() {
        let of = || WATCHER.lock().unwrap().as_ref().map(|w| w.0);
        watch(1, Box::new(|_| {}));
        watch(2, Box::new(|_| {}));
        unwatch(1); // noticed late that it was cancelled
        assert_eq!((of(), WATCHING.load(Ordering::Relaxed)), (Some(2), true));
        watch(1, Box::new(|_| {})); // started late
        assert_eq!(of(), Some(2));
        unwatch(2);
        assert_eq!((of(), WATCHING.load(Ordering::Relaxed)), (None, false));
    }

    #[test]
    fn known_dpi_skips_keep() {
        let mut s = crate::protocol::DEFAULT_SETTINGS;
        s.dpi_count = 3;
        s.dpi[..3].copy_from_slice(&[800, 1600, 3200]);
        s.active_stage = 2;
        assert_eq!(known_dpi(&s), Some(1600));
        s.dpi[1] = 0; // DPI the app cannot show (KEEP)
        assert_eq!(known_dpi(&s), None);
        s.dpi[1] = 1600;
        s.active_stage = 0; // stage 7/8 the app cannot show
        assert_eq!(known_dpi(&s), None);
    }

    #[test]
    fn calendar_days() {
        assert_eq!(day_number("1970-01-01"), Some(0));
        let d = day_number("2026-12-14").unwrap();
        assert_eq!(date_of(d), "2026-12-14");
        assert_eq!((d + 3).rem_euclid(7), 0); // 14 Dec 2026 is a Monday
        assert_eq!(date_of(d - 7 - 14), "2026-11-23");
        assert_eq!(date_of(day_number("2024-03-01").unwrap() - 1), "2024-02-29");
    }

    #[test]
    fn counts_go_into_the_day_and_the_hour() {
        let dir = std::env::temp_dir().join(format!("spirit-stats-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = Stats::load(dir.join("usage.json"));
        let click = Delta { left: 1, ..Default::default() };
        s.add("2026-12-14", 1000, click);
        s.add("2026-12-14", 1000, Delta { meters: 0.5, ..click });
        s.add("2026-12-14", 1001, click);
        assert_eq!(s.days().len(), 1);
        assert_eq!(s.days()[0].left, 3);
        let h = s.hours();
        assert_eq!((h.len(), h[0].h, h[0].left, h[1].left), (2, 1000, 2, 1));
        assert!((h[0].meters - 0.5).abs() < 1e-9);
        let _ = std::fs::remove_dir_all(dir);
    }
}
