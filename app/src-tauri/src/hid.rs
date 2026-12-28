//! Minimal Windows HID transport for the mouse's config interface.
//!
//! Replaces the `hidapi` crate: its `HidApi::new()` always enumerates every HID device and asks each one
//! for its name, and one slow device on the test laptop made that take 60 s. Here only device paths are
//! listed (no device is opened) and only paths with this mouse's VID/PID and interface MI_02 are opened.

use std::ptr::{null, null_mut};

use crate::rec;
#[cfg(test)]
use crate::replay;
use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    CM_Get_DevNode_Status, CM_Get_Device_IDW, CM_Get_Parent, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
    SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW, SetupDiGetDeviceRegistryPropertyW,
    CR_SUCCESS, DIGCF_ALLCLASSES, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, DN_HAS_PROBLEM, SPDRP_HARDWAREID,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HidD_FreePreparsedData, HidD_GetHidGuid, HidD_GetPreparsedData, HidD_GetProductString, HidD_SetFeature, HidP_GetCaps, HIDP_CAPS,
    HIDP_STATUS_SUCCESS,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
    WAIT_TIMEOUT,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows_sys::Win32::System::Threading::{CreateEventW, WaitForSingleObject};
use windows_sys::Win32::System::IO::{CancelIo, DeviceIoControl, GetOverlappedResult, OVERLAPPED};

const REPORT_LEN: usize = 65; // report ID 0 + 64 bytes

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Which of the plugged-in devices the drivers on this thread get to see, by `unit_of`. With two mice connected the worker
/// hides one from every driver this way (`device.rs`, "more than one mouse"), so no driver has to know about it.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum See {
    #[default]
    All,
    Only(Vec<String>),
    Not(Vec<String>),
}

/// Drivers on this thread see these devices from now on. Returns what they saw before. An open device stays open.
pub fn see(s: See) -> See {
    SEE.replace(s)
}

fn seen(path: &str) -> bool {
    SEE.with_borrow(|s| match s {
        See::All => true,
        See::Only(units) => units.contains(&unit_of(path)),
        See::Not(units) => units.is_empty() || !units.contains(&unit_of(path)),
    })
}

/// The device a path belongs to: every interface of one receiver, cable or Bluetooth mouse gives the same text, two
/// receivers of the same model give two. It can hold a serial number, so it never leaves the program as it is.
pub fn unit_of(path: &str) -> String {
    let key = path.to_lowercase();
    if let Some(u) = UNITS.with_borrow(|m| m.get(&key).cloned()) {
        return u;
    }
    all_paths(); // fills UNITS
    UNITS.with_borrow(|m| m.get(&key).cloned()).unwrap_or_else(|| {
        // gone meanwhile, or a path made up by a test: told apart by its ids only
        path_ids(path).map_or(key, |(v, p)| format!("{v:04x}:{p:04x}"))
    })
}

/// `unit_of` for the device node of a HID interface: its parent, or the device above that for one of several interfaces.
unsafe fn unit_of_node(node: u32) -> Option<String> {
    let up = |n: u32| {
        let mut p = 0u32;
        (CM_Get_Parent(&mut p, n, 0) == CR_SUCCESS).then_some(p)
    };
    let id = |n: u32| {
        let mut buf = [0u16; 400];
        (CM_Get_Device_IDW(n, buf.as_mut_ptr(), buf.len() as u32, 0) == CR_SUCCESS)
            .then(|| String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(buf.len())]).to_lowercase())
    };
    let p = up(node)?;
    let name = id(p)?;
    if name.contains("&mi_") { id(up(p)?) } else { Some(name) }
}

/// These devices (`unit_of`) have a keyboard, but Windows runs none of theirs: held back by a device-install policy, or its
/// driver failed. Keys the mouse presses itself (macros, a button set to a key) then go nowhere. Nothing is opened.
pub fn keyboard_blocked(units: &[String]) -> bool {
    #[cfg(test)]
    if replay::paths().is_some() {
        return false;
    }
    !units.is_empty() && none_works(&keyboards(units))
}

/// `works` per keyboard: there is one, and none of them works.
fn none_works(works: &[bool]) -> bool {
    !works.is_empty() && !works.contains(&true)
}

/// The keyboards of `units` as Windows sees them, also those without a driver: whether each one works.
fn keyboards(units: &[String]) -> Vec<bool> {
    let mut out = Vec::new();
    unsafe {
        let set = SetupDiGetClassDevsW(null(), wide("HID").as_ptr(), null_mut(), DIGCF_PRESENT | DIGCF_ALLCLASSES);
        if set as isize == INVALID_HANDLE_VALUE as isize {
            return out;
        }
        for i in 0.. {
            let mut node: SP_DEVINFO_DATA = std::mem::zeroed();
            node.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
            if SetupDiEnumDeviceInfo(set, i, &mut node) == 0 {
                break;
            }
            let mut buf = [0u16; 1024];
            let size = std::mem::size_of_val(&buf) as u32;
            if SetupDiGetDeviceRegistryPropertyW(set, &node, SPDRP_HARDWAREID, null_mut(), buf.as_mut_ptr().cast(), size, null_mut()) == 0
                || !String::from_utf16_lossy(&buf).contains("HID_DEVICE_SYSTEM_KEYBOARD")
                || !unit_of_node(node.DevInst).is_some_and(|u| units.contains(&u))
            {
                continue;
            }
            let (mut status, mut problem) = (0, 0);
            if CM_Get_DevNode_Status(&mut status, &mut problem, node.DevInst, 0) == CR_SUCCESS {
                out.push(status & DN_HAS_PROBLEM == 0);
            }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out
}

/// Paths of HID interfaces whose path contains all of `needles` (lower-case), of the devices drivers may see (`see`).
/// Nothing is opened.
fn list_paths(needles: &[&str]) -> Vec<String> {
    let mut all = every_path(needles);
    all.retain(|p| seen(p));
    all
}

fn every_path(needles: &[&str]) -> Vec<String> {
    #[cfg(test)]
    if let Some(all) = replay::paths() {
        UNITS.with_borrow_mut(|m| {
            for p in &all {
                m.insert(p.to_lowercase(), replay::unit(p));
            }
        });
        return all.into_iter().filter(|p| needles.iter().all(|n| p.contains(n))).collect();
    }
    let mut out = Vec::new();
    unsafe {
        let mut guid: GUID = std::mem::zeroed();
        HidD_GetHidGuid(&mut guid);
        let set = SetupDiGetClassDevsW(&guid, null(), null_mut(), DIGCF_PRESENT | DIGCF_DEVICEINTERFACE);
        if set as isize == INVALID_HANDLE_VALUE as isize {
            return out;
        }
        let mut i = 0u32;
        loop {
            let mut ifd: SP_DEVICE_INTERFACE_DATA = std::mem::zeroed();
            ifd.cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
            if SetupDiEnumDeviceInterfaces(set, null(), &guid, i, &mut ifd) == 0 {
                break;
            }
            i += 1;
            let mut need = 0u32;
            SetupDiGetDeviceInterfaceDetailW(set, &ifd, null_mut(), 0, &mut need, null_mut());
            if need == 0 {
                continue;
            }
            // u32 buffer keeps the struct 4-byte aligned
            let mut buf = vec![0u32; (need as usize).div_ceil(4)];
            let detail = buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
            (*detail).cbSize = std::mem::size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
            let mut node: SP_DEVINFO_DATA = std::mem::zeroed();
            node.cbSize = std::mem::size_of::<SP_DEVINFO_DATA>() as u32;
            if SetupDiGetDeviceInterfaceDetailW(set, &ifd, detail, need, null_mut(), &mut node) == 0 {
                continue;
            }
            let p = std::ptr::addr_of!((*detail).DevicePath) as *const u16;
            let len = (0..).take_while(|&k| *p.add(k) != 0).count();
            let path = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            let lower = path.to_lowercase();
            if needles.iter().all(|n| lower.contains(n)) {
                UNITS.with_borrow_mut(|m| {
                    if !m.contains_key(&lower) {
                        if let Some(u) = unit_of_node(node.DevInst) {
                            m.insert(lower, u);
                        }
                    }
                });
                out.push(path);
            }
        }
        SetupDiDestroyDeviceInfoList(set);
    }
    out
}

unsafe fn open_handle(path: &str, access: u32, flags: u32) -> Option<HANDLE> {
    let w = wide(path);
    let h = CreateFileW(w.as_ptr(), access, FILE_SHARE_READ | FILE_SHARE_WRITE, null(), OPEN_EXISTING, flags, null_mut());
    (h != INVALID_HANDLE_VALUE).then_some(h)
}

/// Top-level collection of one HID interface: usage page/usage and report lengths (report ID byte included).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Collection {
    pub page: u16,
    pub usage: u16,
    pub in_len: u16,
    pub out_len: u16,
    pub feature_len: u16,
}

unsafe fn handle_caps(h: HANDLE) -> Option<Collection> {
    let mut pp = 0isize;
    let mut out = None;
    if HidD_GetPreparsedData(h, &mut pp as *mut isize as _) {
        let mut caps: HIDP_CAPS = std::mem::zeroed();
        if HidP_GetCaps(pp as _, &mut caps) == HIDP_STATUS_SUCCESS {
            out = Some(Collection {
                page: caps.UsagePage,
                usage: caps.Usage,
                in_len: caps.InputReportByteLength,
                out_len: caps.OutputReportByteLength,
                feature_len: caps.FeatureReportByteLength,
            });
        }
        HidD_FreePreparsedData(pp as _);
    }
    out
}

/// Collection info of a path, opened with query-only access (nothing can be sent this way).
pub fn collection(path: &str) -> Option<Collection> {
    #[cfg(test)]
    if replay::on() {
        return replay::collection(path);
    }
    unsafe {
        let h = open_handle(path, 0, 0)?;
        let c = handle_caps(h);
        CloseHandle(h);
        c
    }
}

/// Every HID collection of `vid`/`pid` with its report lengths. Lists and queries only; nothing is sent.
pub fn collections(vid: u16, pid: u16) -> Vec<(String, Collection)> {
    let paths = list_paths(&[&format!("vid_{vid:04x}"), &format!("pid_{pid:04x}")]);
    paths.into_iter().filter_map(|p| collection(&p).map(|c| (p, c))).collect()
}

/// HID product string of a path (query-only access), e.g. "USB Receiver", "SPIRIT", "ATLAS Lite".
pub fn product_string(path: &str) -> Option<String> {
    #[cfg(test)]
    if replay::on() {
        return replay::product(path);
    }
    unsafe {
        let h = open_handle(path, 0, 0)?;
        let mut buf = [0u16; 128];
        let ok = HidD_GetProductString(h, buf.as_mut_ptr() as _, (buf.len() * 2) as u32);
        CloseHandle(h);
        if !ok {
            return None;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..len]))
    }
}

/// The product string of each of these collections of one device ("" = none), for lists of everything that is plugged in.
pub fn product_strings(cols: &[(String, Collection)]) -> Vec<String> {
    names_of(cols.iter().map(|(p, _)| p.as_str()), product_string)
}

/// Some devices do not answer when asked for their name, and Windows gives up after 5 s only: one such wait is enough, the
/// other paths are not asked.
fn names_of<'a>(paths: impl Iterator<Item = &'a str>, mut ask: impl FnMut(&str) -> Option<String>) -> Vec<String> {
    let mut silent = false;
    let name = |p| {
        if silent {
            return String::new();
        }
        let asked = std::time::Instant::now();
        let name = ask(p).unwrap_or_default();
        silent = name.is_empty() && asked.elapsed() >= std::time::Duration::from_secs(1);
        name
    };
    paths.map(name).collect()
}

/// All paths of `vid`/`pid` whose collection has usage page `page` (and `usage`, when given), with their product
/// string. For mice that share one VID/PID and are told apart by name (Press Play Spirit / NOVA / ATLAS Lite).
pub fn find_named(vid: u16, pid: u16, page: u16, usage: Option<u16>) -> Vec<(String, String)> {
    list_paths(&[&format!("vid_{vid:04x}"), &format!("pid_{pid:04x}")])
        .into_iter()
        .filter(|p| collection(p).is_some_and(|c| c.page == page && usage.is_none_or(|u| c.usage == u)))
        .map(|p| {
            let name = product_string(&p).unwrap_or_default();
            (p, name)
        })
        .collect()
}

fn usage_page(path: &str) -> Option<u16> {
    collection(path).map(|c| c.page)
}

/// First interface of `vid`/`pid` (optionally only interface `mi`) whose top-level collection has usage page
/// `page` (and `usage`, when given). Lists and queries only; nothing is sent.
pub fn find_collection(vid: u16, pid: u16, mi: Option<u8>, page: u16, usage: Option<u16>) -> Option<String> {
    let mut needles = vec![format!("vid_{vid:04x}"), format!("pid_{pid:04x}")];
    if let Some(mi) = mi {
        needles.push(format!("mi_{mi:02x}"));
    }
    let refs: Vec<&str> = needles.iter().map(String::as_str).collect();
    list_paths(&refs).into_iter().find(|p| collection(p).is_some_and(|c| c.page == page && usage.is_none_or(|u| c.usage == u)))
}

/// Config interface (usage page `usage_page`) of the device with `vid`/`pid`, interface `mi`.
pub fn find(vid: u16, pid: u16, mi: u8, page: u16) -> Option<String> {
    let needles = [format!("vid_{vid:04x}"), format!("pid_{pid:04x}"), format!("mi_{mi:02x}")];
    let refs: Vec<&str> = needles.iter().map(String::as_str).collect();
    list_paths(&refs).into_iter().find(|p| usage_page(p) == Some(page))
}

/// PIDs of every plugged-in HID interface with this VID (one enumeration). Only lists paths: nothing is opened.
pub fn pids_of(vid: u16) -> Vec<u16> {
    let mut pids: Vec<u16> = list_paths(&[&format!("vid_{vid:04x}")])
        .iter()
        .filter_map(|p| {
            let i = p.find("pid_")? + 4;
            u16::from_str_radix(p.get(i..i + 4)?, 16).ok()
        })
        .collect();
    pids.sort();
    pids.dedup();
    pids
}

/// VID/PID in a device path such as `\\?\hid#vid_046d&pid_c52b&mi_02#...`.
pub fn path_ids(path: &str) -> Option<(u16, u16)> {
    let lower = path.to_lowercase();
    let hex = |key: &str| {
        let i = lower.find(key)? + key.len();
        u16::from_str_radix(lower.get(i..i + 4)?, 16).ok()
    };
    Some((hex("vid_")?, hex("pid_")?))
}

/// Interface number (`mi_xx`) in a device path, when it has one.
pub fn interface_of(path: &str) -> Option<u8> {
    let lower = path.to_lowercase();
    let i = lower.find("mi_")? + 3;
    u8::from_str_radix(lower.get(i..i + 2)?, 16).ok()
}

/// Collection number (`&colxx`) in a device path, when it has one.
pub fn col_of(path: &str) -> Option<u8> {
    let lower = path.to_lowercase();
    let i = lower.find("&col")? + 4;
    u8::from_str_radix(lower.get(i..i + 2)?, 16).ok()
}

/// (VID, PID) of every plugged-in HID interface, from one listing. Only lists paths: nothing is opened or sent.
pub fn present_ids() -> Vec<(u16, u16)> {
    let mut ids: Vec<(u16, u16)> = list_paths(&[]).iter().filter_map(|p| path_ids(p)).collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Path of every plugged-in HID interface, also of the devices drivers do not see now, from one listing (under 1 ms here).
/// Kept in memory only, to see what comes and goes: a mouse whose cable and receiver share an id still has two paths.
pub fn all_paths() -> Vec<String> {
    every_path(&[])
}

/// (VID, PID) of these paths, of the devices drivers may see.
pub fn ids_of(paths: &[String]) -> Vec<(u16, u16)> {
    let mut ids: Vec<(u16, u16)> = paths.iter().filter(|p| seen(p)).filter_map(|p| path_ids(p)).collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Some HID interface with this VID/PID is plugged in. Only lists paths: nothing is opened or sent.
pub fn present(vid: u16, pid: u16) -> bool {
    !list_paths(&[&format!("vid_{vid:04x}"), &format!("pid_{pid:04x}")]).is_empty()
}

thread_local! {
    static SEE: std::cell::RefCell<See> = const { std::cell::RefCell::new(See::All) };
    /// Lower-case path -> `unit_of`.
    static UNITS: std::cell::RefCell<std::collections::HashMap<String, String>> = std::cell::RefCell::default();
    /// Paths of the interfaces open on this thread.
    static OPEN: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
    /// Paths that were opened since `forget_opened`, for drivers that keep no device open.
    static OPENED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Runs `f` for other devices than the open mouse's: what drivers see and what counts as opened is as before afterwards, also
/// when `f` panics.
pub fn apart<T>(s: See, f: impl FnOnce() -> T) -> T {
    struct Back(See, Vec<String>);
    impl Drop for Back {
        fn drop(&mut self) {
            see(std::mem::take(&mut self.0));
            OPENED.set(std::mem::take(&mut self.1));
        }
    }
    let _back = Back(see(s), OPENED.take());
    f()
}

pub fn forget_opened() {
    OPENED.take();
}

/// A driver opened this path (`Device` says so itself).
pub fn note_opened(path: &str) {
    OPENED.with_borrow_mut(|v| {
        if !v.iter().any(|p| p == path) {
            v.push(path.into());
        }
    });
}

/// The devices (`unit_of`) that are open on this thread, else those opened since `forget_opened`.
pub fn units_in_use() -> Vec<String> {
    let open = OPEN.with_borrow(Vec::clone);
    let mut units: Vec<String> = if open.is_empty() { OPENED.with_borrow(Vec::clone) } else { open }.iter().map(|p| unit_of(p)).collect();
    units.sort();
    units.dedup();
    units
}

/// One of these interfaces is open on this thread.
pub fn is_open(paths: &[&String]) -> bool {
    OPEN.with_borrow(|open| open.iter().any(|o| paths.iter().any(|p| p.eq_ignore_ascii_case(o))))
}

/// An open HID interface. One overlapped read is kept pending between calls, like hidapi does.
pub struct Device {
    handle: HANDLE,
    read_ov: Box<OVERLAPPED>,
    read_buf: Vec<u8>,
    pending: bool,
    write_ov: Box<OVERLAPPED>,
    /// For the recorder and the replayed mouse.
    path: String,
    /// Report lengths of the opened collection (zeros if the caps could not be read).
    pub caps: Collection,
}

// The handle is only used from the HID worker thread; moving it there is fine.
unsafe impl Send for Device {}

fn last_error(what: &str) -> String {
    format!("{what} gagal (kode {})", unsafe { GetLastError() })
}

impl Device {
    pub fn open(path: &str) -> Result<Device, String> {
        Self::open_access(path, GENERIC_READ | GENERIC_WRITE)
    }

    /// Like `open`, but falls back to query-only access (as hidapi does) for collections Windows keeps for itself
    /// (mouse, keyboard): feature reports still work on such a handle, input/output reports do not.
    pub fn open_shared(path: &str) -> Result<Device, String> {
        Self::open(path).or_else(|_| Self::open_access(path, 0))
    }

    fn open_access(path: &str, access: u32) -> Result<Device, String> {
        let r = Self::open_raw(path, access);
        let c = r.as_ref().map(|d| d.caps).unwrap_or_default();
        rec::call(path, c, if access == 0 { "open0" } else { "open" }, None, None, r.as_ref().map(|_| None).map_err(String::as_str));
        if r.is_ok() {
            OPEN.with_borrow_mut(|open| open.push(path.into()));
            note_opened(path);
        }
        r
    }

    fn open_raw(path: &str, access: u32) -> Result<Device, String> {
        #[cfg(test)]
        if replay::on() {
            let caps = replay::open(path, access == 0)?;
            let ov = || Box::new(unsafe { std::mem::zeroed() });
            return Ok(Device { handle: null_mut(), read_ov: ov(), read_buf: Vec::new(), pending: false, write_ov: ov(), path: path.into(), caps });
        }
        unsafe {
            let handle = open_handle(path, access, FILE_FLAG_OVERLAPPED).ok_or_else(|| last_error("membuka device"))?;
            let mut read_ov: Box<OVERLAPPED> = Box::new(std::mem::zeroed());
            let mut write_ov: Box<OVERLAPPED> = Box::new(std::mem::zeroed());
            read_ov.hEvent = CreateEventW(null(), 1, 0, null());
            write_ov.hEvent = CreateEventW(null(), 1, 0, null());
            let caps = handle_caps(handle).unwrap_or_default();
            let read_buf = vec![0; (caps.in_len as usize).max(REPORT_LEN)];
            Ok(Device { handle, read_ov, read_buf, pending: false, write_ov, path: path.into(), caps })
        }
    }

    /// Write one report, its ID byte in front (0 = it has none). Windows refuses one that is shorter than the output report
    /// of the collection, so it is filled up with zeros (hidapi does the same). Waits up to 1 s.
    pub fn write(&mut self, data: &[u8]) -> Result<usize, String> {
        let mut full = data.to_vec();
        full.resize(data.len().max(self.caps.out_len as usize), 0);
        let data = &full[..];
        let r = self.write_raw(data);
        rec::call(&self.path, self.caps, "write", data.first().copied(), Some(data), r.as_ref().map(|_| None).map_err(String::as_str));
        r
    }

    fn write_raw(&mut self, data: &[u8]) -> Result<usize, String> {
        #[cfg(test)]
        if self.handle.is_null() {
            return replay::write(&self.path, data);
        }
        unsafe {
            let mut done = 0u32;
            let ov = &mut *self.write_ov as *mut OVERLAPPED;
            if WriteFile(self.handle, data.as_ptr(), data.len() as u32, &mut done, ov) == 0 {
                if GetLastError() != ERROR_IO_PENDING {
                    return Err(last_error("menulis ke device"));
                }
                if WaitForSingleObject((*ov).hEvent, 1000) != WAIT_OBJECT_0 {
                    CancelIo(self.handle);
                    // Wait for the cancel to land: the kernel still writes into write_ov and reads `data`
                    // until the IRP completes, so returning (and maybe dropping) first would corrupt memory.
                    GetOverlappedResult(self.handle, ov, &mut done, 1);
                    return Err("menulis ke device: timeout".into());
                }
                if GetOverlappedResult(self.handle, ov, &mut done, 0) == 0 {
                    return Err(last_error("menulis ke device"));
                }
            }
            Ok(done as usize)
        }
    }

    /// Output report `id` with `data`, padded with zeros to the collection's output report length
    /// (WebHID `sendReport(id, data)`). The caller checks its own whitelist before calling this.
    pub fn write_report(&mut self, id: u8, data: &[u8]) -> Result<usize, String> {
        let mut buf = vec![0u8; (self.caps.out_len as usize).max(data.len() + 1)];
        buf[0] = id;
        buf[1..1 + data.len()].copy_from_slice(data);
        self.write(&buf)
    }

    /// Feature report `id` with `data`, padded to the feature report length (WebHID `sendFeatureReport`).
    pub fn set_feature(&mut self, id: u8, data: &[u8]) -> Result<(), String> {
        let mut buf = vec![0u8; (self.caps.feature_len as usize).max(data.len() + 1)];
        buf[0] = id;
        buf[1..1 + data.len()].copy_from_slice(data);
        let r = self.set_feature_raw(&buf);
        rec::call(&self.path, self.caps, "set_feature", Some(id), Some(&buf), r.as_ref().map(|_| None).map_err(String::as_str));
        r
    }

    fn set_feature_raw(&mut self, buf: &[u8]) -> Result<(), String> {
        #[cfg(test)]
        if self.handle.is_null() {
            return replay::set_feature(&self.path, buf);
        }
        if unsafe { HidD_SetFeature(self.handle, buf.as_ptr() as _, buf.len() as u32) } {
            Ok(())
        } else {
            Err(last_error("set feature"))
        }
    }

    /// Read feature report `id` (WebHID `receiveFeatureReport`): returns the report with its ID byte first.
    /// Done with an overlapped IOCTL_HID_GET_FEATURE (HidD_GetFeature is not safe on an overlapped handle). Waits up to 1 s.
    pub fn get_feature(&mut self, id: u8) -> Result<Vec<u8>, String> {
        let r = self.get_feature_raw(id);
        rec::call(&self.path, self.caps, "get_feature", Some(id), None, r.as_deref().map(Some).map_err(String::as_str));
        r
    }

    fn get_feature_raw(&mut self, id: u8) -> Result<Vec<u8>, String> {
        let mut buf = vec![0u8; (self.caps.feature_len as usize).max(2)];
        buf[0] = id;
        let got = self.ask_feature(&mut buf)?;
        // a count of 0 says nothing about the answer: all of it stays
        if got > 0 {
            buf.truncate(feature_got(id, got, buf.len()));
        }
        Ok(buf)
    }

    /// Fills `buf` (its first byte is the ID asked for) and gives the count as Windows does: see `feature_got`.
    fn ask_feature(&mut self, buf: &mut [u8]) -> Result<usize, String> {
        #[cfg(test)]
        if self.handle.is_null() {
            return replay::get_feature(&self.path, buf);
        }
        const IOCTL_HID_GET_FEATURE: u32 = 0x000B_0192;
        unsafe {
            let ov = &mut *self.write_ov as *mut OVERLAPPED;
            windows_sys::Win32::System::Threading::ResetEvent((*ov).hEvent);
            let mut got = 0u32;
            let len = buf.len() as u32;
            let p = buf.as_mut_ptr();
            if DeviceIoControl(self.handle, IOCTL_HID_GET_FEATURE, p as _, len, p as _, len, &mut got, ov) == 0 {
                if GetLastError() != ERROR_IO_PENDING {
                    return Err(last_error("get feature"));
                }
                if WaitForSingleObject((*ov).hEvent, 1000) != WAIT_OBJECT_0 {
                    CancelIo(self.handle);
                    GetOverlappedResult(self.handle, ov, &mut got, 1); // the kernel must be done with `buf`
                    return Err("get feature: timeout".into());
                }
                if GetOverlappedResult(self.handle, ov, &mut got, 0) == 0 {
                    return Err(last_error("get feature"));
                }
            }
            Ok(got as usize)
        }
    }

    /// Input report `id` asked for over the control pipe (GET_REPORT(Input), HidD_GetInputReport), overlapped like
    /// `get_feature`. The id is the first byte of the answer. Waits up to 1 s.
    pub fn get_input(&mut self, id: u8) -> Result<Vec<u8>, String> {
        let r = self.get_input_raw(id);
        rec::call(&self.path, self.caps, "get_input", Some(id), None, r.as_deref().map(Some).map_err(String::as_str));
        r
    }

    fn get_input_raw(&mut self, id: u8) -> Result<Vec<u8>, String> {
        #[cfg(test)]
        if self.handle.is_null() {
            return replay::get(&self.path, "get_input", id);
        }
        const IOCTL_HID_GET_INPUT_REPORT: u32 = 0x000B_01A2;
        let mut buf = vec![0u8; (self.caps.in_len as usize).max(2)];
        buf[0] = id;
        unsafe {
            let ov = &mut *self.write_ov as *mut OVERLAPPED;
            windows_sys::Win32::System::Threading::ResetEvent((*ov).hEvent);
            let mut got = 0u32;
            let len = buf.len() as u32;
            let p = buf.as_mut_ptr();
            if DeviceIoControl(self.handle, IOCTL_HID_GET_INPUT_REPORT, p as _, len, p as _, len, &mut got, ov) == 0 {
                if GetLastError() != ERROR_IO_PENDING {
                    return Err(last_error("get input"));
                }
                if WaitForSingleObject((*ov).hEvent, 1000) != WAIT_OBJECT_0 {
                    CancelIo(self.handle);
                    GetOverlappedResult(self.handle, ov, &mut got, 1); // the kernel must be done with `buf`
                    return Err("get input: timeout".into());
                }
                if GetOverlappedResult(self.handle, ov, &mut got, 0) == 0 {
                    return Err(last_error("get input"));
                }
            }
        }
        Ok(buf)
    }

    /// Read one input report into `buf`. Returns Ok(0) when nothing arrived within `ms` milliseconds.
    pub fn read_timeout(&mut self, buf: &mut [u8], ms: i32) -> Result<usize, String> {
        let r = self.read_raw(buf, ms);
        let got = r.as_ref().map(|&n| Some(&buf[..n])).map_err(String::as_str);
        rec::call(&self.path, self.caps, "read", None, None, got);
        r
    }

    fn read_raw(&mut self, buf: &mut [u8], ms: i32) -> Result<usize, String> {
        #[cfg(test)]
        if self.handle.is_null() {
            return replay::read(&self.path, buf, ms);
        }
        unsafe {
            let ov = &mut *self.read_ov as *mut OVERLAPPED;
            let mut got = 0u32;
            if !self.pending {
                windows_sys::Win32::System::Threading::ResetEvent((*ov).hEvent);
                let ok = ReadFile(self.handle, self.read_buf.as_mut_ptr(), self.read_buf.len() as u32, &mut got, ov);
                if ok == 0 {
                    if GetLastError() != ERROR_IO_PENDING {
                        return Err(last_error("membaca device"));
                    }
                    self.pending = true;
                }
            }
            if self.pending {
                match WaitForSingleObject((*ov).hEvent, ms.max(0) as u32) {
                    WAIT_OBJECT_0 => {}
                    WAIT_TIMEOUT => return Ok(0),
                    _ => return Err(last_error("menunggu device")),
                }
                self.pending = false;
                if GetOverlappedResult(self.handle, ov, &mut got, 0) == 0 {
                    return Err(last_error("membaca device"));
                }
            }
            let n = (got as usize).min(buf.len());
            buf[..n].copy_from_slice(&self.read_buf[..n]);
            Ok(n)
        }
    }
}

/// Bytes of a feature report that count, its ID byte included, when Windows says it moved `got` of them. A report without
/// an ID (`id` 0) still has the zero in front, but Windows leaves that byte out of `got` (hidapi and Chromium correct for
/// it too): cut at `got`, the answer lost its last byte and drivers took the zero for the first data byte.
fn feature_got(id: u8, got: usize, full: usize) -> usize {
    (got + usize::from(id == 0)).clamp(1, full)
}

impl Drop for Device {
    fn drop(&mut self) {
        // gone already when the thread itself ends
        let _ = OPEN.try_with(|open| {
            let mut open = open.borrow_mut();
            if let Some(i) = open.iter().position(|p| *p == self.path) {
                open.swap_remove(i);
            }
        });
        #[cfg(test)]
        if self.handle.is_null() {
            return;
        }
        unsafe {
            if self.pending {
                CancelIo(self.handle);
                let mut got = 0u32;
                GetOverlappedResult(self.handle, &mut *self.read_ov, &mut got, 1);
            }
            CloseHandle(self.handle);
            CloseHandle(self.read_ov.hEvent);
            CloseHandle(self.write_ov.hEvent);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_keyboard_is_only_blocked_when_none_works() {
        assert!(none_works(&[false]) && none_works(&[false, false]));
        // no keyboard at all is not a blocked one, and one that works is enough
        assert!(!none_works(&[]) && !none_works(&[true]) && !none_works(&[false, true]));
        assert!(!keyboard_blocked(&[]));
    }

    /// The mice plugged in here: whether Windows runs their keyboard. Run by hand:
    /// `cargo test keyboards_here -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn keyboards_here() {
        for p in all_paths().iter().filter(|p| p.contains("&col01") || p.contains("&mi_00#")) {
            println!("{:04X?} {:?}", path_ids(p), keyboards(&[unit_of(p)]));
        }
    }

    /// The counts Windows gives for the 90 data bytes of a Razer mouse (91 with the zero in front) and for reports with an ID.
    #[test]
    fn a_feature_report_without_an_id_keeps_its_last_byte() {
        assert_eq!(feature_got(0, 90, 91), 91);
        assert_eq!(feature_got(0, 64, 65), 65);
        // counted with the zero after all: never more than there is
        assert_eq!(feature_got(0, 91, 91), 91);
        // with an ID the count is right, a short answer stays short
        assert_eq!([feature_got(5, 6, 6), feature_got(5, 3, 6), feature_got(5, 0, 6)], [6, 3, 1]);
    }

    #[test]
    fn a_device_that_does_not_tell_its_name_is_asked_once() {
        let mut asked = Vec::new();
        let names = names_of(["a", "b", "c", "d"].into_iter(), |p| {
            asked.push(p.to_string());
            if p == "c" {
                std::thread::sleep(std::time::Duration::from_millis(1050));
            }
            (p == "b").then(|| "Mouse".to_string())
        });
        assert_eq!(names, ["", "Mouse", "", ""]);
        assert_eq!(asked, ["a", "b", "c"]);
    }

    #[test]
    fn ids_from_path() {
        assert_eq!(path_ids(r"\\?\hid#vid_046d&pid_c52b&mi_02&col01#8&1#{4d1e55b2}"), Some((0x046D, 0xC52B)));
        assert_eq!((col_of(r"\\?\hid#vid_046d&pid_c52b&mi_02&Col0a#8"), col_of(r"\\?\hid#vid_046d&mi_02#8")), (Some(10), None));
        assert_eq!(path_ids(r"\\?\HID#VID_A8A5&PID_2255&MI_00#7&1"), Some((0xA8A5, 0x2255)));
        // Bluetooth style paths have no vid_/pid_ pair
        assert_eq!(path_ids(r"\\?\hid#{00001124-0000}_vid&0002046d_pid&b023#9&1"), None);
        assert_eq!(path_ids(r"\\?\hid#vid_04"), None);
    }
}
