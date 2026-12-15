//! Small Win32 helpers: which app is in front, and which apps have windows open.

use windows_sys::Win32::Foundation::{CloseHandle, HWND, LPARAM};
use windows_sys::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetForegroundWindow, GetWindow, GetWindowTextLengthW, GetWindowThreadProcessId, IsWindowVisible, GW_OWNER,
};

fn exe_of_window(h: HWND) -> Option<String> {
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
