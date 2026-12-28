//! Dell MS900 back / forward buttons done on the PC, the way Dell Display and Peripheral Manager does it.
//!
//! Proof (DDPM 2.4.0.17, read statically; docs/dell-protocol.md "Button actions are done on the PC"):
//! - Takeover, Dongle.dll 0x180006990 (called from the MS900 plugin 0x180009220): feature report `08 FF 01 mask slot`,
//!   SET only, no reply read. Mask bit = 1 << (button id - 1); DDPM's MS900 default profile lists button 4 (back) and
//!   5 (forward), so 0x08 / 0x10. `08 FF 01 00 slot` gives every button back.
//! - While taken, the receiver reports those buttons as input report `01 07 slot 03 mask` (Dongle.dll 0x180008420,
//!   case 7, type 3 = mouse, byte 4 = buttons down) and the service runs the action (MS900 plugin 0x180009600).
//! - DDPM sends the takeover again whenever the receiver lists its paired mice again (Dongle.dll 0x180010760 ->
//!   0x1800109e8) and applies the profile again after the PC resumes; here: on connect and on `01 06` (working status).
//!
//! Nothing is stored in the mouse: a taken button does nothing without a program that listens. So the buttons are given
//! back (mask 00) when the driver lets go, and a small guard process (`wispmouse.exe --dell-guard <pid> <marker>`)
//! gives them back when Wispmouse ends in any other way (crash, killed). The marker file exists only while a takeover
//! may be active; whoever gives the buttons back removes it, and a Wispmouse that starts and finds it gives them back
//! (or takes them again) first.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::driver::{ButtonAction, Onboard, NO_ONBOARD, RAW_BUTTON};
use crate::protocol::Button;

/// `08 FF` internal command, sub 01 = button takeover.
pub const CMD_INTERNAL: u8 = 0xFF;
pub const SUB_TAKEOVER: u8 = 0x01;
/// Button slots (0-based, as in `State.buttons`) DDPM lets the user assign on the MS900: back (id 4), forward (id 5).
pub const TAKEABLE: [usize; 2] = [3, 4];
/// Every mask bit the MS900 takeover may carry (back 0x08, forward 0x10). 0x80 (Smart Pointer) and the others never.
pub const MASK_ALLOWED: u8 = 0x18;
/// Argument that turns wispmouse.exe into the guard (handled by `guard_main` before anything else starts).
pub const GUARD_ARG: &str = "--dell-guard";
const BUTTONS_FILE: &str = "dell-ms900-buttons.json";
const MARKER_FILE: &str = "dell-ms900-takeover";

/// What the MS900 does without Wispmouse: left, right, middle, back, forward; the rest is filler for the shared model.
pub const STOCK: [Button; 8] = [
    [0x20, 0x01, 0, 0],
    [0x20, 0x02, 0, 0],
    [0x20, 0x04, 0, 0],
    [0x20, 0x08, 0, 0],
    [0x20, 0x10, 0, 0],
    [0, 0, 0, 0],
    [0x21, 0x38, 0x01, 0],
    [0x21, 0x38, 0xFF, 0],
];

/// Lock the PC (`LockWorkStation`; a synthesized Win+L is ignored by Windows). Dell's "Lock".
pub const LOCK: Button = [RAW_BUTTON, 0x4C, 0, 0];

const fn a(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

/// The DDPM actions (DPMService's built-in catalogue, `actions` JSON) that map onto Wispmouse's own button codes, plus
/// Wispmouse's clicks and DPI +/-. Left out: Dell's Shutdown / Sleep / Sign out / Calculator / Open file / folder / web
/// page (need Dell's own components or a path), Smart Pointer (Dell's overlay), zoom in / out (Ctrl + Alt + wheel), and
/// the Word / Excel / PowerPoint / Outlook sets (a keyboard shortcut does the same).
pub static ACTIONS: &[ButtonAction] = &[
    a("Tombol mouse", "Back", [0x20, 0x08, 0, 0]),
    a("Tombol mouse", "Forward", [0x20, 0x10, 0, 0]),
    a("Tombol mouse", "Klik kiri", [0x20, 0x01, 0, 0]),
    a("Tombol mouse", "Klik kanan", [0x20, 0x02, 0, 0]),
    a("Tombol mouse", "Klik tengah", [0x20, 0x04, 0, 0]),
    a("Tombol mouse", "Nonaktif", [0, 0, 0, 0]),
    a("DPI", "DPI +", [0xF0, 0x01, 0x01, 0]),
    a("DPI", "DPI −", [0xF0, 0x01, 0x02, 0]),
    a("Media", "Volume +", [0x30, 0xE9, 0, 0]),
    a("Media", "Volume −", [0x30, 0xEA, 0, 0]),
    a("Media", "Mute", [0x30, 0xE2, 0, 0]),
    a("Media", "Play / Pause", [0x30, 0xCD, 0, 0]),
    a("Media", "Lagu berikutnya", [0x30, 0xB5, 0, 0]),
    a("Media", "Lagu sebelumnya", [0x30, 0xB6, 0, 0]),
    a("Media", "Beranda browser", [0x30, 0x23, 0x02, 0]),
    a("Windows", "Tampilkan desktop", [0x10, 0x08, 0x07, 0]),
    a("Windows", "Task View", [0x10, 0x08, 0x2B, 0]),
    a("Windows", "Ganti aplikasi", [0x10, 0x04, 0x2B, 0]),
    a("Windows", "Cari", [0x10, 0x08, 0x16, 0]),
    a("Windows", "Pengaturan", [0x10, 0x08, 0x0C, 0]),
    a("Windows", "Perangkat", [0x10, 0x08, 0x0E, 0]),
    a("Windows", "Action Center", [0x10, 0x08, 0x04, 0]),
    a("Windows", "Notifikasi", [0x10, 0x08, 0x11, 0]),
    a("Windows", "Screen Snip", [0x10, 0x0A, 0x16, 0]),
    a("Windows", "Maksimalkan jendela", [0x10, 0x08, 0x52, 0]),
    a("Windows", "Minimalkan jendela", [0x10, 0x08, 0x51, 0]),
    a("Windows", "Tutup jendela", [0x10, 0x04, 0x3D, 0]),
    a("Windows", "Ketik dengan suara", [0x10, 0x08, 0x0B, 0]),
    a("Windows", "Output suara", [0x10, 0x09, 0x19, 0]),
    a("Windows", "Copilot", [0x10, 0x0A, 0x72, 0]),
    a("Windows", "Kunci PC", LOCK),
    a("Edit", "Cut", [0x10, 0x01, 0x1B, 0]),
    a("Edit", "Copy", [0x10, 0x01, 0x06, 0]),
    a("Edit", "Paste", [0x10, 0x01, 0x19, 0]),
    a("Edit", "Cari di halaman", [0x10, 0x01, 0x09, 0]),
    a("Edit", "Simpan", [0x10, 0x01, 0x16, 0]),
    a("Edit", "Cetak", [0x10, 0x01, 0x13, 0]),
    a("Edit", "Tab browser baru", [0x10, 0x01, 0x17, 0]),
    a("Edit", "Zoom normal", [0x10, 0x01, 0x27, 0]),
];

pub const ONBOARD: Onboard = Onboard {
    remappable: &TAKEABLE,
    button_actions: ACTIONS,
    buttons_on_pc: true,
    // the window's own names; slot 5 (no DPI-cycle button known on the MS900) is hidden
    button_labels: &["Kiri", "Kanan", "Tengah", "Samping belakang", "Samping depan", "", "Scroll atas", "Scroll bawah"],
    ..NO_ONBOARD
};

// ---------------------------------------------------------------- frames and events (pure)

/// `08 FF 01 mask slot` (Dongle.dll 0x180006990: buffer `[08 FF] [01] [mask] [slot]`).
pub fn takeover_req(mask: u8, slot: u8) -> Vec<u8> {
    vec![super::REPORT_ID, CMD_INTERNAL, SUB_TAKEOVER, mask, slot]
}

/// The takeover mask for a button table: a back / forward button that is not its stock action is taken.
pub fn mask_of(b: &[Button; 8]) -> u8 {
    TAKEABLE.iter().filter(|&&i| b[i] != STOCK[i]).fold(0, |m, &i| m | 1 << i)
}

#[derive(Debug, PartialEq)]
pub enum Event {
    /// Taken buttons now down (mask bits as in the takeover).
    Buttons(u8),
    /// Working status of the paired mouse (`01 06 slot v`, toggles 00 / 01 while it wakes and sleeps).
    Status(u8),
}

/// Input report 1 of the receiver for paired slot `slot` (Dongle.dll 0x180008420).
pub fn parse_event(slot: u8, r: &[u8]) -> Option<Event> {
    if r.len() < 3 || r[0] != 0x01 || r[2] != slot {
        return None;
    }
    match r[1] {
        0x07 if r.len() >= 5 && r[3] == 0x03 => Some(Event::Buttons(r[4] & MASK_ALLOWED)),
        0x06 if r.len() >= 4 => Some(Event::Status(r[3])),
        _ => None,
    }
}

/// An action Wispmouse can run for a taken button.
pub fn action_ok(b: &Button) -> bool {
    ACTIONS.iter().any(|x| x.code == *b) || matches!(b, [0x10, m, k, 0] if *m <= 0x0F && key_vk(*k).is_some())
}

/// `new` may only change the back / forward buttons, each to an action Wispmouse runs or to its stock action.
pub fn check_buttons(cur: &[Button; 8], new: &[Button; 8]) -> Result<(), String> {
    for i in 0..8 {
        if new[i] == cur[i] {
            continue;
        }
        if !TAKEABLE.contains(&i) {
            return Err(format!("Tombol {} mouse ini tidak bisa diatur", i + 1));
        }
        if new[i] != STOCK[i] && !action_ok(&new[i]) {
            return Err(format!("Aksi untuk tombol {} tidak dikenal", i + 1));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- input to Windows (planned purely, sent by `Sink`)

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Input {
    /// Virtual key, up, extended.
    Key(u16, bool, bool),
    /// SendInput mouse flags and mouseData (XBUTTON1 / 2).
    Mouse(u32, u32),
    Lock,
}

const MOUSEEVENTF_LEFTDOWN: u32 = 0x0002;
const MOUSEEVENTF_RIGHTDOWN: u32 = 0x0008;
const MOUSEEVENTF_MIDDLEDOWN: u32 = 0x0020;
const MOUSEEVENTF_XDOWN: u32 = 0x0080;

/// HID keyboard usage -> (virtual key, extended).
pub fn key_vk(u: u8) -> Option<(u16, bool)> {
    let vk = match u {
        4..=29 => 0x41 + (u - 4) as u16,
        30..=38 => 0x31 + (u - 30) as u16,
        39 => 0x30,
        40 => 0x0D,
        41 => 0x1B,
        42 => 0x08,
        43 => 0x09,
        44 => 0x20,
        45 => 0xBD,
        46 => 0xBB,
        47 => 0xDB,
        48 => 0xDD,
        49 | 50 => 0xDC,
        51 => 0xBA,
        52 => 0xDE,
        53 => 0xC0,
        54 => 0xBC,
        55 => 0xBE,
        56 => 0xBF,
        57 => 0x14,
        58..=69 => 0x70 + (u - 58) as u16,
        70 => 0x2C,
        71 => 0x91,
        72 => 0x13,
        83 => 0x90,
        85 => 0x6A,
        86 => 0x6D,
        87 => 0x6B,
        89..=97 => 0x61 + (u - 89) as u16,
        98 => 0x60,
        99 => 0x6E,
        100 => 0xE2,
        104..=115 => 0x7C + (u - 104) as u16,
        224 => 0xA2,
        225 => 0xA0,
        226 => 0xA4,
        229 => 0xA1,
        _ => {
            let ext = match u {
                73 => 0x2D,
                74 => 0x24,
                75 => 0x21,
                76 => 0x2E,
                77 => 0x23,
                78 => 0x22,
                79 => 0x27,
                80 => 0x25,
                81 => 0x28,
                82 => 0x26,
                84 => 0x6F,
                88 => 0x0D,
                101 => 0x5D,
                227 => 0x5B,
                228 => 0xA3,
                230 => 0xA5,
                231 => 0x5C,
                _ => return None,
            };
            return Some((ext, true));
        }
    };
    Some((vk, false))
}

/// Media / consumer usage -> virtual key.
fn media_vk(u: u16) -> Option<u16> {
    Some(match u {
        0xE9 => 0xAF,
        0xEA => 0xAE,
        0xE2 => 0xAD,
        0xCD => 0xB3,
        0xB5 => 0xB0,
        0xB6 => 0xB1,
        0x223 => 0xAC,
        _ => return None,
    })
}

const MODS: [(u8, u16, bool); 4] = [(1, 0xA2, false), (2, 0xA0, false), (4, 0xA4, false), (8, 0x5B, true)];

/// Inputs for pressing (`up` false) or releasing an action. DPI +/- and "off" send nothing here.
pub fn inputs(b: &Button, up: bool) -> Vec<Input> {
    match *b {
        [0x20, m, 0, 0] => {
            let (flags, data) = match m {
                1 => (MOUSEEVENTF_LEFTDOWN, 0),
                2 => (MOUSEEVENTF_RIGHTDOWN, 0),
                4 => (MOUSEEVENTF_MIDDLEDOWN, 0),
                8 => (MOUSEEVENTF_XDOWN, 1),
                16 => (MOUSEEVENTF_XDOWN, 2),
                _ => return vec![],
            };
            // the UP flag of each button is the DOWN flag shifted left once
            vec![Input::Mouse(if up { flags << 1 } else { flags }, data)]
        }
        [0x10, mods, key, 0] => {
            let Some((vk, ext)) = key_vk(key) else { return vec![] };
            let mut v: Vec<Input> = MODS.iter().filter(|(bit, ..)| mods & bit != 0).map(|&(_, k, e)| Input::Key(k, false, e)).collect();
            v.push(Input::Key(vk, false, ext));
            if up {
                v.reverse();
                v.iter_mut().for_each(|i| {
                    if let Input::Key(_, u, _) = i {
                        *u = true;
                    }
                });
            }
            v
        }
        [0x30, lo, hi, 0] => media_vk(lo as u16 | (hi as u16) << 8).map_or(vec![], |vk| vec![Input::Key(vk, up, true)]),
        LOCK if !up => vec![Input::Lock],
        _ => vec![],
    }
}

/// DPI step asked by an action: +1, -1, or 0.
pub fn dpi_step(b: &Button) -> i8 {
    match b {
        [0xF0, 0x01, 0x01, 0] => 1,
        [0xF0, 0x01, 0x02, 0] => -1,
        _ => 0,
    }
}

/// Where inputs go: Windows, or a list in tests.
pub trait Sink: Send {
    /// False = Windows did not take them (the screen is locked).
    fn send(&mut self, v: &[Input]) -> bool;
}

pub struct Windows;

#[link(name = "user32")]
extern "system" {
    fn LockWorkStation() -> i32;
}

impl Sink for Windows {
    fn send(&mut self, v: &[Input]) -> bool {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
            MapVirtualKeyW, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYEVENTF_EXTENDEDKEY,
            KEYEVENTF_KEYUP, MAPVK_VK_TO_VSC, MOUSEINPUT,
        };
        let mut out: Vec<INPUT> = Vec::new();
        for i in v {
            match *i {
                Input::Key(vk, up, ext) => {
                    let flags = if up { KEYEVENTF_KEYUP } else { 0 } | if ext { KEYEVENTF_EXTENDEDKEY } else { 0 };
                    let scan = unsafe { MapVirtualKeyW(vk as u32, MAPVK_VK_TO_VSC) } as u16;
                    out.push(INPUT {
                        r#type: INPUT_KEYBOARD,
                        Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: vk, wScan: scan, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
                    });
                }
                Input::Mouse(flags, data) => out.push(INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 { mi: MOUSEINPUT { dx: 0, dy: 0, mouseData: data, dwFlags: flags, time: 0, dwExtraInfo: 0 } },
                }),
                Input::Lock => unsafe {
                    LockWorkStation();
                },
            }
        }
        out.is_empty() || unsafe { SendInput(out.len() as u32, out.as_ptr(), std::mem::size_of::<INPUT>() as i32) } == out.len() as u32
    }
}

/// Turns button masks into presses and releases. A release uses the action the button was pressed with, so a change
/// of assignment while a button is down never leaves a key held.
pub struct Runner<S: Sink> {
    pub sink: S,
    down: u8,
    held: [Option<Button>; 8],
    /// DPI steps for the driver thread (it owns the receiver handle that writes the DPI).
    pub dpi: Arc<AtomicI8>,
}

impl<S: Sink> Runner<S> {
    pub fn new(sink: S, dpi: Arc<AtomicI8>) -> Self {
        Runner { sink, down: 0, held: [None; 8], dpi }
    }

    pub fn mask(&mut self, mask: u8, map: &[Button; 8]) {
        for &i in &TAKEABLE {
            let bit = 1u8 << i;
            if mask & bit != 0 && self.down & bit == 0 {
                let b = map[i];
                self.sink.send(&inputs(&b, false));
                let step = dpi_step(&b);
                if step != 0 {
                    self.dpi.fetch_add(step, Ordering::Relaxed);
                }
                self.held[i] = Some(b);
            } else if mask & bit == 0 && self.down & bit != 0 {
                if let Some(b) = self.held[i].take() {
                    self.sink.send(&inputs(&b, true));
                }
            }
        }
        self.down = mask & MASK_ALLOWED;
    }

    /// Everything still down goes up (listener stops, buttons given back).
    pub fn release_all(&mut self) {
        let map = [[0; 4]; 8];
        self.mask(0, &map);
    }
}

// ---------------------------------------------------------------- listener thread

/// Reads the receiver's input reports on its own handle and runs the actions; stops on `stop` or a read error.
pub struct Listener {
    stop: Arc<AtomicBool>,
    pub done: Arc<AtomicBool>,
    /// Set when the mouse's working status turns non-zero again (woke, came back): the driver sends the takeover again.
    pub status: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl Listener {
    pub fn spawn(path: &str, slot: u8, map: Arc<Mutex<[Button; 8]>>, dpi: Arc<AtomicI8>) -> Result<Listener, String> {
        let mut dev = crate::hid::Device::open(path)?;
        let stop = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let status = Arc::new(AtomicBool::new(false));
        let (s, d, st) = (stop.clone(), done.clone(), status.clone());
        let join = std::thread::Builder::new()
            .name("dell-buttons".into())
            .spawn(move || {
                let mut run = Runner::new(Windows, dpi);
                let mut buf = [0u8; 64];
                let mut last_status = None;
                while !s.load(Ordering::Relaxed) {
                    match dev.read_timeout(&mut buf, 200) {
                        Ok(0) => {}
                        Ok(n) => match parse_event(slot, &buf[..n]) {
                            Some(Event::Buttons(m)) => {
                                let table = *map.lock().unwrap();
                                run.mask(m, &table);
                            }
                            Some(Event::Status(v)) => {
                                if v != 0 && last_status.is_some_and(|l| l != v) {
                                    st.store(true, Ordering::Relaxed);
                                }
                                last_status = Some(v);
                            }
                            None => {}
                        },
                        Err(_) => break,
                    }
                }
                run.release_all();
                d.store(true, Ordering::Relaxed);
            })
            .map_err(|e| e.to_string())?;
        Ok(Listener { stop, done, status, join: Some(join) })
    }
}

impl Drop for Listener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

// ---------------------------------------------------------------- saved buttons and the marker

#[derive(Serialize, Deserialize)]
struct Saved {
    buttons: [Button; 8],
}

pub fn load_buttons(dir: &Path) -> [Button; 8] {
    let b = std::fs::read(dir.join(BUTTONS_FILE)).ok().and_then(|j| serde_json::from_slice::<Saved>(&j).ok()).map_or(STOCK, |s| s.buttons);
    // a file edited by hand (or from an older list) never brings an action we would not run
    if check_buttons(&STOCK, &b).is_ok() {
        b
    } else {
        STOCK
    }
}

pub fn save_buttons(dir: &Path, b: &[Button; 8]) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(format!("{BUTTONS_FILE}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec(&Saved { buttons: *b }).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, dir.join(BUTTONS_FILE)).map_err(|e| format!("pilihan tombol gagal disimpan: {e}"))
}

pub fn marker(dir: &Path) -> PathBuf {
    dir.join(MARKER_FILE)
}

/// (slot, owner pid) of a takeover that may still be active.
pub fn read_marker(path: &Path) -> Option<(u8, u32)> {
    let t = std::fs::read_to_string(path).ok()?;
    let mut it = t.split_whitespace();
    let slot: u8 = it.next()?.parse().ok()?;
    let pid: u32 = it.next()?.parse().ok()?;
    (1..=super::SLOTS).contains(&slot).then_some((slot, pid))
}

/// Written before the takeover is sent, so a crash right after it still gives the buttons back.
pub fn write_marker(path: &Path, slot: u8, pid: u32) -> Result<(), String> {
    std::fs::write(path, format!("{slot} {pid}")).map_err(|e| format!("penanda tombol gagal ditulis: {e}"))
}

/// Removes the marker only while it still belongs to `pid` (a newer run may have written its own since).
pub fn remove_marker(path: &Path, pid: u32) {
    if read_marker(path).is_some_and(|(_, p)| p == pid) {
        let _ = std::fs::remove_file(path);
    }
}

/// What the takeover state should become: the mask to send now, or None when nothing is to be sent. `sent` is the
/// mask last sent in this run (None = nothing yet), `stale` the slot of a marker left by an earlier run.
pub fn next_mask(want: u8, sent: Option<u8>, stale: Option<u8>) -> Option<u8> {
    match sent {
        Some(s) if s == want => None,
        Some(_) => Some(want),
        None if want != 0 || stale.is_some() => Some(want),
        None => None,
    }
}

// ---------------------------------------------------------------- guard process

/// Gives the buttons back once `pid` (a process of `exe`) has ended, if the marker is still there and still names it.
/// `give_back(slot)` sends `08 FF 01 00 slot`, the only frame the guard sends. Ends after `tries`, receiver or not.
pub fn guard_run(pid: u32, exe: &str, marker: &Path, mut give_back: impl FnMut(u8) -> bool, tries: u32, pause: Duration) {
    wait_for(pid, exe);
    // only the takeover of the run it guards: a newer run's marker is that run's guard's
    let Some((slot, owner)) = read_marker(marker) else { return };
    if owner != pid {
        return;
    }
    for _ in 0..tries.max(1) {
        // the receiver refuses SETs for a few seconds while the mouse sleeps (Windows error 31): try again
        if give_back(slot) {
            remove_marker(marker, pid);
            return;
        }
        std::thread::sleep(pause);
    }
}

/// Waits until process `pid` ends. A pid that is gone, or now belongs to another program (reused after the app ended),
/// returns at once: the app it named has ended.
fn wait_for(pid: u32, exe: &str) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject, INFINITE, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    };
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return;
        }
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let name = if QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len) != 0 {
            String::from_utf16_lossy(&buf[..len as usize]).rsplit('\\').next().unwrap_or("").to_string()
        } else {
            String::new()
        };
        if name.eq_ignore_ascii_case(exe) {
            WaitForSingleObject(h, INFINITE);
        }
        CloseHandle(h);
    }
}

/// The marker the guard may act on: an absolute path to this driver's marker file (inside the config folder the app
/// gave it), nothing else.
pub fn marker_ok(path: &Path) -> bool {
    path.is_absolute() && path.file_name().is_some_and(|n| n == MARKER_FILE)
}

/// The app's config folder as Tauri makes it (`app_config_dir`: roaming AppData + the identifier in tauri.conf.json),
/// worked out without Tauri: the guard returns from `main` before Tauri starts.
pub fn app_config_dir() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(|a| PathBuf::from(a).join("com.wispmouse"))
}

/// `path` is the marker in folder `dir` (compared without case, as Windows paths are).
pub fn marker_in(path: &Path, dir: &Path) -> bool {
    marker_ok(path) && path.parent().is_some_and(|p| p.to_string_lossy().to_lowercase() == dir.to_string_lossy().to_lowercase())
}

static GUARD: Mutex<Option<std::process::Child>> = Mutex::new(None);

/// Starts the guard for this run if none is alive. Not in tests (the test binary would run itself).
pub fn ensure_guard(marker: &Path) -> Result<(), String> {
    if cfg!(test) {
        return Ok(());
    }
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const DETACHED_PROCESS: u32 = 0x0000_0008;
    let mut g = GUARD.lock().unwrap();
    if g.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None))) {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let child = std::process::Command::new(exe)
        .arg(GUARD_ARG)
        .arg(std::process::id().to_string())
        .arg(marker)
        .creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS)
        .spawn()
        .map_err(|e| format!("penjaga tombol Dell gagal dijalankan: {e}"))?;
    *g = Some(child);
    Ok(())
}

/// Sends `08 FF 01 00 slot` on every Dell receiver collection (the guard has no driver state).
pub fn give_back_all(slot: u8) -> bool {
    let f = takeover_req(0, slot);
    if !super::allowed(super::Model::Receiver, &f) {
        return false;
    }
    let mut ok = false;
    for (path, _) in crate::hid::find_named(super::VID, super::PID_RECEIVER, super::USAGE_PAGE, Some(super::USAGE)) {
        if let Ok(mut d) = crate::hid::Device::open_shared(&path) {
            if d.caps.feature_len as usize == super::REPORT_LEN && d.set_feature(f[0], &f[1..]).is_ok() {
                ok = true;
            }
        }
    }
    ok
}

/// `wispmouse.exe --dell-guard <pid> <marker>`: true when this process is the guard (it has done its work, the caller
/// returns at once). Any other start: false, nothing done.
pub fn guard_main() -> bool {
    let args: Vec<String> = std::env::args().collect();
    let Some(i) = args.iter().position(|a| a == GUARD_ARG) else { return false };
    let exe = std::env::current_exe().ok().and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()));
    if let (Some(pid), Some(m), Some(exe)) = (args.get(i + 1).and_then(|p| p.parse::<u32>().ok()), args.get(i + 2), exe) {
        let m = Path::new(m);
        if app_config_dir().is_some_and(|d| marker_in(m, &d)) {
            guard_run(pid, &exe, m, give_back_all, 10, Duration::from_secs(1));
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Rec(Vec<Input>);
    impl Sink for Rec {
        fn send(&mut self, v: &[Input]) -> bool {
            self.0.extend_from_slice(v);
            true
        }
    }

    fn dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wisp-dell-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn frames_and_events_match_ddpm() {
        assert_eq!(takeover_req(0x18, 1), [0x08, 0xFF, 0x01, 0x18, 0x01]);
        assert_eq!(takeover_req(0, 2), [0x08, 0xFF, 0x01, 0x00, 0x02]);
        assert_eq!(parse_event(1, &[0x01, 0x07, 0x01, 0x03, 0x08]), Some(Event::Buttons(0x08)));
        assert_eq!(parse_event(1, &[0x01, 0x07, 0x01, 0x03, 0x00]), Some(Event::Buttons(0)));
        // other bits never reach an action; another slot, a keyboard (type 1) or another report are ignored
        assert_eq!(parse_event(1, &[0x01, 0x07, 0x01, 0x03, 0xFF]), Some(Event::Buttons(0x18)));
        assert_eq!(parse_event(2, &[0x01, 0x07, 0x01, 0x03, 0x08]), None);
        assert_eq!(parse_event(1, &[0x01, 0x07, 0x01, 0x01, 0x08]), None);
        assert_eq!(parse_event(1, &[0x08, 0x07, 0x01, 0x03, 0x08]), None);
        assert_eq!(parse_event(1, &[0x01, 0x06, 0x01, 0x01, 0x01]), Some(Event::Status(1)));
        assert_eq!(parse_event(1, &[0x01, 0x06, 0x01, 0x00, 0x01]), Some(Event::Status(0)));
    }

    #[test]
    fn mask_follows_the_table() {
        assert_eq!(mask_of(&STOCK), 0);
        let mut b = STOCK;
        b[3] = [0x30, 0xE9, 0, 0];
        assert_eq!(mask_of(&b), 0x08);
        b[4] = [0x20, 0x08, 0, 0]; // forward made back: still taken (the mouse would send forward)
        assert_eq!(mask_of(&b), 0x18);
        b[3] = STOCK[3];
        assert_eq!(mask_of(&b), 0x10);
    }

    #[test]
    fn only_back_and_forward_with_known_actions() {
        let mut b = STOCK;
        b[3] = [0x10, 0x01, 0x06, 0];
        b[4] = LOCK;
        assert!(check_buttons(&STOCK, &b).is_ok());
        b[0] = [0x20, 0x02, 0, 0];
        assert!(check_buttons(&STOCK, &b).is_err(), "left is not assignable");
        let mut c = STOCK;
        c[3] = [0x10, 0x10, 0x06, 0];
        assert!(check_buttons(&STOCK, &c).is_err(), "unknown modifier bit");
        c[3] = [0x10, 0x00, 0x03, 0];
        assert!(check_buttons(&STOCK, &c).is_err(), "not a key");
        c[3] = [RAW_BUTTON, 0x99, 0, 0];
        assert!(check_buttons(&STOCK, &c).is_err(), "unknown raw record");
        for x in ACTIONS {
            let mut d = STOCK;
            d[4] = x.code;
            assert!(check_buttons(&STOCK, &d).is_ok(), "{}", x.label);
            assert!(dpi_step(&x.code) != 0 || x.code == [0; 4] || !inputs(&x.code, false).is_empty(), "{} does something", x.label);
        }
    }

    #[test]
    fn inputs_press_and_release() {
        // Ctrl+C: Ctrl down, C down; then C up, Ctrl up
        assert_eq!(
            inputs(&[0x10, 0x01, 0x06, 0], false),
            vec![Input::Key(0xA2, false, false), Input::Key(0x43, false, false)]
        );
        assert_eq!(inputs(&[0x10, 0x01, 0x06, 0], true), vec![Input::Key(0x43, true, false), Input::Key(0xA2, true, false)]);
        // Win+Shift+S: Win is an extended key
        assert_eq!(
            inputs(&[0x10, 0x0A, 0x16, 0], false),
            vec![Input::Key(0xA0, false, false), Input::Key(0x5B, false, true), Input::Key(0x53, false, false)]
        );
        assert_eq!(inputs(&[0x20, 0x08, 0, 0], false), vec![Input::Mouse(0x80, 1)]);
        assert_eq!(inputs(&[0x20, 0x10, 0, 0], true), vec![Input::Mouse(0x100, 2)]);
        assert_eq!(inputs(&[0x20, 0x01, 0, 0], true), vec![Input::Mouse(0x04, 0)]);
        assert_eq!(inputs(&[0x30, 0xE9, 0, 0], false), vec![Input::Key(0xAF, false, true)]);
        assert_eq!(inputs(&[0x30, 0x23, 0x02, 0], true), vec![Input::Key(0xAC, true, true)]);
        assert_eq!(inputs(&LOCK, false), vec![Input::Lock]);
        assert!(inputs(&LOCK, true).is_empty());
        assert!(inputs(&[0, 0, 0, 0], false).is_empty());
        assert_eq!(key_vk(0x72), Some((0x86, false)), "F23 (Copilot)");
        assert_eq!(key_vk(0x52), Some((0x26, true)), "arrow up");
    }

    #[test]
    fn runner_releases_what_it_pressed() {
        let dpi = Arc::new(AtomicI8::new(0));
        let mut r = Runner::new(Rec::default(), dpi.clone());
        let mut map = STOCK;
        map[3] = [0x10, 0x04, 0x2B, 0]; // Alt+Tab, held while the button is down
        map[4] = [0xF0, 0x01, 0x01, 0];
        r.mask(0x08, &map);
        assert_eq!(r.sink.0, vec![Input::Key(0xA4, false, false), Input::Key(0x09, false, false)]);
        // the assignment changes while the button is down: the release still matches the press
        map[3] = [0x30, 0xE9, 0, 0];
        r.mask(0x00, &map);
        assert_eq!(&r.sink.0[2..], &[Input::Key(0x09, true, false), Input::Key(0xA4, true, false)]);
        r.mask(0x10, &map);
        r.mask(0x10, &map); // repeated report: no second step
        assert_eq!(dpi.load(Ordering::Relaxed), 1);
        // stopping with a button down lets it go
        r.sink.0.clear();
        r.mask(0x08, &map);
        r.release_all();
        assert_eq!(r.sink.0, vec![Input::Key(0xAF, false, true), Input::Key(0xAF, true, true)]);
    }

    #[test]
    fn saved_buttons_round_trip_and_bad_files() {
        let d = dir("saved");
        assert_eq!(load_buttons(&d), STOCK);
        let mut b = STOCK;
        b[3] = [0x30, 0xCD, 0, 0];
        save_buttons(&d, &b).unwrap();
        assert_eq!(load_buttons(&d), b);
        std::fs::write(d.join(BUTTONS_FILE), r#"{"buttons":[[32,1,0,0],[32,2,0,0],[32,4,0,0],[192,153,0,0],[32,16,0,0],[0,0,0,0],[33,56,1,0],[33,56,255,0]]}"#).unwrap();
        assert_eq!(load_buttons(&d), STOCK, "unknown action in the file");
        std::fs::write(d.join(BUTTONS_FILE), "{").unwrap();
        assert_eq!(load_buttons(&d), STOCK);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn what_to_send() {
        assert_eq!(next_mask(0, None, None), None, "nothing taken, nothing left over: send nothing");
        assert_eq!(next_mask(0, None, Some(1)), Some(0), "left over from a crash: give back");
        assert_eq!(next_mask(0x08, None, None), Some(0x08));
        assert_eq!(next_mask(0x08, Some(0x08), None), None);
        assert_eq!(next_mask(0, Some(0x08), None), Some(0));
        assert_eq!(next_mask(0x18, Some(0x08), None), Some(0x18));
    }

    /// Crash: Wispmouse is gone while the marker is there; the guard gives the buttons back and removes the marker.
    #[test]
    fn guard_gives_back_after_a_crash() {
        let d = dir("guard");
        let m = marker(&d);
        let mut child = std::process::Command::new("cmd").args(["/C", "exit 3"]).spawn().unwrap();
        let pid = child.id();
        write_marker(&m, 2, pid).unwrap();
        child.wait().unwrap(); // the "app" died
        let mut sent = vec![];
        let mut fail_once = true;
        guard_run(
            pid,
            "cmd.exe",
            &m,
            |slot| {
                sent.push(slot);
                // first try refused (mouse asleep, error 31), second accepted
                !std::mem::replace(&mut fail_once, false)
            },
            5,
            Duration::from_millis(1),
        );
        assert_eq!(sent, vec![2, 2]);
        assert!(!m.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// Normal exit: the driver gave the buttons back and removed the marker first; the guard then sends nothing.
    #[test]
    fn guard_does_nothing_after_a_normal_exit() {
        let d = dir("guard-normal");
        let mut child = std::process::Command::new("cmd").args(["/C", "exit 0"]).spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        let mut sent = 0;
        guard_run(pid, "cmd.exe", &marker(&d), |_| { sent += 1; true }, 5, Duration::from_millis(1));
        assert_eq!(sent, 0);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A marker written by a newer run (another pid) is left alone: that run's guard owns it.
    #[test]
    fn guard_leaves_a_newer_runs_marker() {
        let d = dir("guard-newer");
        let m = marker(&d);
        let mut child = std::process::Command::new("cmd").args(["/C", "exit 0"]).spawn().unwrap();
        let pid = child.id();
        child.wait().unwrap();
        write_marker(&m, 1, pid.wrapping_add(4)).unwrap();
        let mut sent = 0;
        guard_run(pid, "cmd.exe", &m, |_| { sent += 1; true }, 5, Duration::from_millis(1));
        assert_eq!(sent, 0);
        assert!(m.exists());
        remove_marker(&m, pid);
        assert!(m.exists(), "not ours to remove");
        remove_marker(&m, pid.wrapping_add(4));
        assert!(!m.exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// A live pid of another program is not the app (pid reused): no waiting, the buttons go back at once.
    #[test]
    fn guard_does_not_wait_for_another_program() {
        let d = dir("guard-reused");
        let m = marker(&d);
        let mut child = std::process::Command::new("cmd").args(["/C", "ping -n 4 127.0.0.1 >NUL"]).spawn().unwrap();
        let pid = child.id();
        write_marker(&m, 1, pid).unwrap();
        let t = std::time::Instant::now();
        let mut sent = 0;
        guard_run(pid, "wispmouse.exe", &m, |_| { sent += 1; true }, 1, Duration::from_millis(1));
        assert!(t.elapsed() < Duration::from_secs(2) && sent == 1);
        let _ = child.kill();
        let _ = child.wait();
        assert!(marker_ok(&m) && !marker_ok(Path::new("dell-ms900-takeover")) && !marker_ok(&d.join("prefs.json")));
        assert!(marker_in(&m, &d) && !marker_in(&m, &d.join("other")) && !marker_in(&std::env::temp_dir().join(MARKER_FILE), &d));
        // the folder the app sets CONFIG_DIR to (tauri.conf.json identifier)
        let conf = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/tauri.conf.json")).unwrap();
        assert!(conf.contains("\"identifier\": \"com.wispmouse\""));
        assert!(app_config_dir().unwrap().ends_with("com.wispmouse"));
        let _ = std::fs::remove_dir_all(&d);
    }

    /// The guard waits while the app is alive.
    #[test]
    fn guard_waits_for_the_app() {
        let d = dir("guard-wait");
        let m = marker(&d);
        let mut child = std::process::Command::new("cmd").args(["/C", "ping -n 2 127.0.0.1 >NUL"]).spawn().unwrap();
        let pid = child.id();
        write_marker(&m, 1, pid).unwrap();
        let t = std::time::Instant::now();
        let mut at = None;
        guard_run(pid, "cmd.exe", &m, |_| { at = Some(t.elapsed()); true }, 1, Duration::from_millis(1));
        child.wait().unwrap();
        assert!(at.unwrap() >= Duration::from_millis(500), "gave back before the app ended: {at:?}");
        let _ = std::fs::remove_dir_all(&d);
    }
}
