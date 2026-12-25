//! Where Windows keeps its cursors.

use super::*;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RegVal {
    Sz(String),
    Expand(String),
    Dword(u32),
}

/// Values for applying a set: `paths` holds the role files Rust built; every other role gets its Aero value.
pub fn apply_values(paths: &BTreeMap<Role, String>, size: u32) -> Vec<(String, RegVal)> {
    let mut v: Vec<(String, RegVal)> = SCHEME
        .iter()
        .map(|&(name, aero, _)| {
            let val = Role::from_name(name).and_then(|r| paths.get(&r)).cloned().unwrap_or_else(|| aero.to_string());
            (name.to_string(), RegVal::Expand(val))
        })
        .collect();
    v.push(("Scheme Source".into(), RegVal::Dword(0)));
    v.push((String::new(), RegVal::Sz(String::new())));
    v.push(("CursorBaseSize".into(), RegVal::Dword(size)));
    v
}

/// Values for "Bawaan Windows": the Windows Aero system scheme in full.
pub fn default_values(size: u32) -> Vec<(String, RegVal)> {
    let mut v: Vec<(String, RegVal)> = SCHEME.iter().map(|&(name, aero, _)| (name.to_string(), RegVal::Expand(aero.into()))).collect();
    v.push(("Scheme Source".into(), RegVal::Dword(2)));
    v.push((String::new(), RegVal::Sz("Windows Aero".into())));
    v.push(("CursorBaseSize".into(), RegVal::Dword(size)));
    v
}

/// The cursor key. Real code uses HKCU\Control Panel\Cursors; tests use `MemReg`.
pub trait Reg {
    fn set(&mut self, name: &str, val: &RegVal) -> Result<(), String>;
    fn get_str(&self, name: &str) -> Option<String>;
    fn get_dword(&self, name: &str) -> Option<u32>;
}

pub fn write_values(reg: &mut dyn Reg, vals: &[(String, RegVal)]) -> Result<(), String> {
    vals.iter().try_for_each(|(n, v)| reg.set(n, v))
}

/// `%SystemRoot%` expanded (the only variable Wispmouse writes).
pub(super) fn expand(path: &str) -> String {
    let root = std::env::var("SystemRoot").unwrap_or_else(|_| "C:\\Windows".into());
    let lower = path.to_ascii_lowercase();
    match lower.find("%systemroot%") {
        Some(i) => format!("{}{}{}", &path[..i], root, &path[i + "%systemroot%".len()..]),
        None => path.to_string(),
    }
}

#[cfg(windows)]
pub(super) mod win {
    use super::{Reg, RegVal, SCHEME};
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        RegCloseKey, RegCreateKeyExW, RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE,
        REG_DWORD, REG_EXPAND_SZ, REG_OPTION_NON_VOLATILE, REG_SZ,
    };
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        LoadImageW, SetSystemCursor, SystemParametersInfoW, IMAGE_CURSOR, LR_LOADFROMFILE, SPIF_SENDCHANGE, SPIF_UPDATEINIFILE,
        SPI_SETCURSORS,
    };

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(Some(0)).collect()
    }

    /// An open registry key under a root (HKCU\Control Panel\Cursors in the app).
    pub struct WinReg(HKEY);

    impl WinReg {
        pub fn open(root: HKEY, path: &str) -> Result<WinReg, String> {
            let mut h: HKEY = std::ptr::null_mut();
            let p = wide(path);
            let r = unsafe {
                RegCreateKeyExW(
                    root,
                    p.as_ptr(),
                    0,
                    std::ptr::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE | KEY_QUERY_VALUE,
                    std::ptr::null(),
                    &mut h,
                    std::ptr::null_mut(),
                )
            };
            if r != ERROR_SUCCESS {
                return Err(format!("Registry kursor tidak bisa dibuka (kode {r})."));
            }
            Ok(WinReg(h))
        }
        pub fn cursors() -> Result<WinReg, String> {
            WinReg::open(HKEY_CURRENT_USER, "Control Panel\\Cursors")
        }
    }

    impl Drop for WinReg {
        fn drop(&mut self) {
            unsafe { RegCloseKey(self.0) };
        }
    }

    impl Reg for WinReg {
        fn set(&mut self, name: &str, val: &RegVal) -> Result<(), String> {
            let n = wide(name);
            let r = unsafe {
                match val {
                    RegVal::Sz(s) | RegVal::Expand(s) => {
                        let d = wide(s);
                        let typ = if matches!(val, RegVal::Sz(_)) { REG_SZ } else { REG_EXPAND_SZ };
                        RegSetValueExW(self.0, n.as_ptr(), 0, typ, d.as_ptr() as *const u8, (d.len() * 2) as u32)
                    }
                    RegVal::Dword(v) => RegSetValueExW(self.0, n.as_ptr(), 0, REG_DWORD, v.to_le_bytes().as_ptr(), 4),
                }
            };
            if r != ERROR_SUCCESS {
                return Err(format!("Gagal menulis registry kursor \"{name}\" (kode {r})."));
            }
            Ok(())
        }
        fn get_str(&self, name: &str) -> Option<String> {
            let n = wide(name);
            let mut buf = vec![0u16; 1024];
            let mut len = (buf.len() * 2) as u32;
            let mut typ = 0u32;
            let r = unsafe { RegQueryValueExW(self.0, n.as_ptr(), std::ptr::null(), &mut typ, buf.as_mut_ptr() as *mut u8, &mut len) };
            if r != ERROR_SUCCESS || (typ != REG_SZ && typ != REG_EXPAND_SZ) {
                return None;
            }
            let s = String::from_utf16_lossy(&buf[..(len as usize / 2).min(buf.len())]);
            Some(s.trim_end_matches('\0').to_string())
        }
        fn get_dword(&self, name: &str) -> Option<u32> {
            let n = wide(name);
            let mut v = 0u32;
            let mut len = 4u32;
            let mut typ = 0u32;
            let r = unsafe { RegQueryValueExW(self.0, n.as_ptr(), std::ptr::null(), &mut typ, &mut v as *mut u32 as *mut u8, &mut len) };
            (r == ERROR_SUCCESS && typ == REG_DWORD).then_some(v)
        }
    }

    /// Tell Windows to reload the cursors from the registry, then load every role at `size` px right away.
    /// The system owns a handle given to SetSystemCursor, so it is not destroyed here.
    pub fn reload(reg: &dyn Reg, size: u32) {
        unsafe { SystemParametersInfoW(SPI_SETCURSORS, 0, std::ptr::null_mut(), SPIF_UPDATEINIFILE | SPIF_SENDCHANGE) };
        for &(name, _, ocr) in SCHEME.iter() {
            let Some(path) = reg.get_str(name).filter(|p| !p.is_empty()) else { continue };
            let p = wide(&super::expand(&path));
            let h = unsafe { LoadImageW(std::ptr::null_mut(), p.as_ptr(), IMAGE_CURSOR, size as i32, size as i32, LR_LOADFROMFILE) };
            if !h.is_null() {
                unsafe { SetSystemCursor(h, ocr) };
            }
        }
    }
}
