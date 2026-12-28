//! Small Win32 helpers: which app is in front, and which apps have windows open.

use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
};

pub fn exe_of_window(h: HWND) -> Option<String> {
    unsafe {
        let mut pid = 0u32;
        GetWindowThreadProcessId(h, &mut pid);
        if pid == 0 {
            return None;
        }
        let ph = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if ph.is_null() {
            return None;
        }
        let mut buf = [0u16; 520];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(ph, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len);
        CloseHandle(ph);
        if ok == 0 {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        path.rsplit('\\').next().map(str::to_string)
    }
}

/// Local wall-clock time: (`YYYY-MM-DD`, minutes since midnight).
pub fn local_now() -> (String, u16) {
    let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    (format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay), t.wHour * 60 + t.wMinute)
}

/// File name of the foreground app's exe, e.g. `VALORANT-Win64-Shipping.exe`.
pub fn foreground_exe() -> Option<String> {
    let h = unsafe { GetForegroundWindow() };
    if h.is_null() {
        return None;
    }
    exe_of_window(h)
}

unsafe extern "system" fn collect(h: HWND, lp: LPARAM) -> i32 {
    let out = &mut *(lp as *mut Vec<HWND>);
    if IsWindowVisible(h) != 0 && GetWindow(h, GW_OWNER).is_null() && GetWindowTextLengthW(h) > 0 {
        out.push(h);
    }
    1
}

/// Exe name of every running process (an in-process snapshot, no tasklist.exe).
pub fn processes() -> Vec<String> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
    };
    let mut names = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return names;
        }
        let mut e = PROCESSENTRY32W { dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e) != 0;
        while ok {
            let len = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
            names.push(String::from_utf16_lossy(&e.szExeFile[..len]));
            ok = Process32NextW(snap, &mut e) != 0;
        }
        CloseHandle(snap);
    }
    names
}

/// Puts one file on the clipboard, as "Copy" in Explorer does: pasting it in a chat attaches it. `owner`: a window of ours.
pub fn copy_file(path: &std::path::Path, owner: isize) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::GlobalFree;
    use windows_sys::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
    use windows_sys::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE, GMEM_ZEROINIT};
    use windows_sys::Win32::UI::Shell::DROPFILES;
    const CF_HDROP: u32 = 15;
    let list: Vec<u16> = path.as_os_str().encode_wide().chain([0, 0]).collect(); // end of the path, end of the list
    let head = std::mem::size_of::<DROPFILES>();
    unsafe {
        // another program may hold it for a moment
        let open = (0..10).any(|i| {
            std::thread::sleep(std::time::Duration::from_millis(if i == 0 { 0 } else { 30 }));
            OpenClipboard(owner as HWND) != 0
        });
        if !open {
            return Err("Clipboard sedang dipakai program lain. Coba lagi.".into());
        }
        let mem = GlobalAlloc(GMEM_MOVEABLE | GMEM_ZEROINIT, head + list.len() * 2);
        let at = if mem.is_null() { std::ptr::null_mut() } else { GlobalLock(mem) as *mut u8 };
        let mut done = false;
        if !at.is_null() {
            at.cast::<DROPFILES>().write_unaligned(DROPFILES { pFiles: head as u32, fWide: 1, ..std::mem::zeroed() });
            std::ptr::copy_nonoverlapping(list.as_ptr().cast::<u8>(), at.add(head), list.len() * 2);
            GlobalUnlock(mem);
            done = EmptyClipboard() != 0 && !SetClipboardData(CF_HDROP, mem).is_null(); // Windows owns the memory from here
        }
        if !done && !mem.is_null() {
            GlobalFree(mem);
        }
        CloseClipboard();
        if done { Ok(()) } else { Err("Laporan tidak bisa disalin.".into()) }
    }
}

/// Exe names of apps that have a visible top-level window, sorted, without duplicates.
pub fn open_apps() -> Vec<String> {
    let mut wins: Vec<HWND> = Vec::new();
    unsafe {
        EnumWindows(Some(collect), &mut wins as *mut Vec<HWND> as LPARAM);
    }
    let mut names: Vec<String> = wins.into_iter().filter_map(exe_of_window).collect();
    names.sort_by_key(|s| s.to_lowercase());
    names.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
    names.retain(|n| !["explorer.exe", "wispmouse.exe", "spirit-tray.exe", "ApplicationFrameHost.exe", "TextInputHost.exe"].iter().any(|x| x.eq_ignore_ascii_case(n)));
    names
}

/// Windows 11 puts every new tray icon behind the "Show hidden icons" arrow. Ask it to show ours on the taskbar, but
/// only while it has no choice stored for the icon: once the user hides (0) or shows (1) it, that stays.
/// `IsPromoted` is what Settings > Personalisation > Taskbar writes; it is not documented, and Windows 10 lacks the key.
/// False = Windows has not listed the icon (yet).
pub fn show_on_taskbar() -> bool {
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, RegSetKeyValueW, HKEY, HKEY_CURRENT_USER, KEY_READ, REG_DWORD, RRF_RT_REG_DWORD, RRF_RT_REG_SZ,
    };
    const ROOT: &str = "Control Panel\\NotifyIconSettings";
    let w = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<u16>>();
    let Ok(exe) = std::env::current_exe() else { return false };
    let exe = exe.to_string_lossy().to_lowercase();
    let mut found = false;
    unsafe {
        let mut root: HKEY = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, w(ROOT).as_ptr(), 0, KEY_READ, &mut root) != 0 {
            return false;
        }
        for i in 0.. {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            if RegEnumKeyExW(root, i, name.as_mut_ptr(), &mut len, std::ptr::null(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) != 0 {
                break;
            }
            let mut path = [0u16; 1024];
            let mut size = std::mem::size_of_val(&path) as u32;
            if RegGetValueW(root, name.as_ptr(), w("ExecutablePath").as_ptr(), RRF_RT_REG_SZ, std::ptr::null_mut(), path.as_mut_ptr().cast(), &mut size) != 0 {
                continue;
            }
            let end = path.iter().position(|&c| c == 0).unwrap_or(path.len());
            if String::from_utf16_lossy(&path[..end]).to_lowercase() != exe {
                continue;
            }
            found = true;
            let mut chosen = 0u32;
            let mut size = 4u32;
            if RegGetValueW(root, name.as_ptr(), w("IsPromoted").as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), (&mut chosen as *mut u32).cast(), &mut size) == 0 {
                continue; // the user's own choice
            }
            let sub = format!("{ROOT}\\{}", String::from_utf16_lossy(&name[..len as usize]));
            RegSetKeyValueW(HKEY_CURRENT_USER, w(&sub).as_ptr(), w("IsPromoted").as_ptr(), REG_DWORD, (&1u32 as *const u32).cast(), 4);
        }
        RegCloseKey(root);
    }
    found
}

#[cfg(test)]
mod tests {
    /// Moves its process to a window station of its own, which has its own clipboard: the user's is left alone. Run it by
    /// name: `cargo test copied_file -- --ignored`.
    #[test]
    #[ignore = "changes the window station of the whole test process"]
    fn a_copied_file_is_on_the_clipboard() {
        use windows_sys::Win32::System::DataExchange::{CloseClipboard, GetClipboardData, OpenClipboard};
        use windows_sys::Win32::UI::Shell::DragQueryFileW;
        #[link(name = "user32")]
        extern "system" {
            fn CreateWindowStationW(name: *const u16, flags: u32, access: u32, sec: *const core::ffi::c_void) -> isize;
            fn SetProcessWindowStation(station: isize) -> i32;
        }
        let path = std::path::Path::new("C:\\Temp\\laporan \u{e9} 1.txt");
        unsafe {
            let own = CreateWindowStationW(std::ptr::null(), 0, 0x37F, std::ptr::null());
            assert!(own != 0 && SetProcessWindowStation(own) != 0);
            super::copy_file(path, 0).unwrap();
            super::copy_file(path, 0).unwrap(); // again over its own
            assert!(OpenClipboard(std::ptr::null_mut()) != 0);
            let h = GetClipboardData(15);
            let mut buf = [0u16; 260];
            assert_eq!(DragQueryFileW(h as _, u32::MAX, std::ptr::null_mut(), 0), 1);
            let n = DragQueryFileW(h as _, 0, buf.as_mut_ptr(), buf.len() as u32) as usize;
            CloseClipboard();
            assert_eq!(String::from_utf16_lossy(&buf[..n]), path.to_string_lossy());
        }
    }
}
