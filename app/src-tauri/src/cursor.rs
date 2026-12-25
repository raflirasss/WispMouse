//! Custom cursors (the "Kursor" tab): cursor sets made of .cur / .ani / .png per Windows role.
//!
//! How it works (see docs/cursor-api.md and docs/custom-cursor-analysis.md):
//! - apply = every role written to `HKCU\Control Panel\Cursors`, then `SPI_SETCURSORS`, then each role is
//!   loaded at `CursorBaseSize` and handed to `SetSystemCursor` so the size shows at once;
//! - "Bawaan Windows" = the Windows Aero system scheme, written in full;
//! - PNG and built-in pictures become a multi-size .cur (32..128 px) with the hotspot scaled per entry;
//! - nothing runs while idle: work happens only inside these commands.
//!
//! Nothing from the webview is trusted: file names, sizes and kinds are read from Rust's own files.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use base64::Engine;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Manager};

mod builtin;
mod image;
mod registry;
#[cfg(test)]
mod tests;

use builtin::*;
use image::*;
use registry::*;

const MAX_FILE: usize = 512 * 1024;
const MAX_PX: u32 = 256;
/// Entries of every .cur that Rust builds (Windows picks the one nearest to CursorBaseSize).
const SIZES: [u32; 5] = [32, 48, 64, 96, 128];
const MAX_NAME: usize = 60;

// ---------------------------------------------------------------- roles

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum Role {
    Arrow,
    Hand,
    IBeam,
    Wait,
    AppStarting,
    Crosshair,
    SizeAll,
    No,
    SizeWE,
    SizeNS,
    SizeNWSE,
    SizeNESW,
}

pub const ROLES: [Role; 12] = [
    Role::Arrow,
    Role::Hand,
    Role::IBeam,
    Role::Wait,
    Role::AppStarting,
    Role::Crosshair,
    Role::SizeAll,
    Role::No,
    Role::SizeWE,
    Role::SizeNS,
    Role::SizeNWSE,
    Role::SizeNESW,
];

impl Role {
    /// Name of the value under HKCU\Control Panel\Cursors.
    pub fn name(self) -> &'static str {
        match self {
            Role::Arrow => "Arrow",
            Role::Hand => "Hand",
            Role::IBeam => "IBeam",
            Role::Wait => "Wait",
            Role::AppStarting => "AppStarting",
            Role::Crosshair => "Crosshair",
            Role::SizeAll => "SizeAll",
            Role::No => "No",
            Role::SizeWE => "SizeWE",
            Role::SizeNS => "SizeNS",
            Role::SizeNWSE => "SizeNWSE",
            Role::SizeNESW => "SizeNESW",
        }
    }
    fn from_name(s: &str) -> Option<Role> {
        ROLES.into_iter().find(|r| r.name() == s)
    }
}

/// Every value Wispmouse writes on apply/reset: (registry name, Windows Aero value, OCR_* id for SetSystemCursor).
/// IBeam and Crosshair are empty in the system scheme (= the built-in system cursors), as Windows writes them.
const SCHEME: [(&str, &str, u32); 17] = [
    ("Arrow", "%SystemRoot%\\cursors\\aero_arrow.cur", 32512),
    ("Hand", "%SystemRoot%\\cursors\\aero_link.cur", 32649),
    ("IBeam", "", 32513),
    ("Wait", "%SystemRoot%\\cursors\\aero_busy.ani", 32514),
    ("AppStarting", "%SystemRoot%\\cursors\\aero_working.ani", 32650),
    ("Crosshair", "", 32515),
    ("SizeAll", "%SystemRoot%\\cursors\\aero_move.cur", 32646),
    ("No", "%SystemRoot%\\cursors\\aero_unavail.cur", 32648),
    ("SizeWE", "%SystemRoot%\\cursors\\aero_ew.cur", 32644),
    ("SizeNS", "%SystemRoot%\\cursors\\aero_ns.cur", 32645),
    ("SizeNWSE", "%SystemRoot%\\cursors\\aero_nwse.cur", 32642),
    ("SizeNESW", "%SystemRoot%\\cursors\\aero_nesw.cur", 32643),
    ("Help", "%SystemRoot%\\cursors\\aero_helpsel.cur", 32651),
    ("NWPen", "%SystemRoot%\\cursors\\aero_pen.cur", 32631),
    ("UpArrow", "%SystemRoot%\\cursors\\aero_up.cur", 32516),
    ("Person", "%SystemRoot%\\cursors\\aero_person.cur", 32672),
    ("Pin", "%SystemRoot%\\cursors\\aero_pin.cur", 32671),
];

// ---------------------------------------------------------------- data shapes (match app/src/core/types.ts)

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Cur,
    Ani,
    Png,
}

/// One image as stored in sets.json (no preview).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct StoredImg {
    file: String,
    kind: Kind,
    hotspot: [u32; 2],
    w: u32,
    h: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct StoredSet {
    id: String,
    name: String,
    roles: BTreeMap<Role, StoredImg>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Data {
    active: Option<String>,
    size: u32,
    sets: Vec<StoredSet>,
    /// files the registry points to now (applied-*)
    #[serde(default)]
    applied: Vec<String>,
}

/// `CursorImg` for the window.
#[derive(Clone, Debug, Serialize)]
pub struct ImgOut {
    file: String,
    kind: Kind,
    hotspot: [u32; 2],
    w: u32,
    h: u32,
    preview: Option<String>,
}

/// `CursorSet` for the window.
#[derive(Clone, Debug, Serialize)]
pub struct SetOut {
    id: String,
    name: String,
    builtin: bool,
    roles: BTreeMap<Role, ImgOut>,
}

/// `CursorState` for the window.
#[derive(Clone, Debug, Serialize)]
pub struct CursorState {
    sets: Vec<SetOut>,
    active: Option<String>,
    size: u32,
}

/// What the window sends on save. Only `file` and `hotspot` are used; kind/w/h/preview are read again from the file.
#[derive(Clone, Debug, Deserialize)]
pub struct ImgIn {
    file: String,
    #[serde(default)]
    hotspot: [f64; 2],
}

#[derive(Clone, Debug, Deserialize)]
pub struct SetIn {
    id: String,
    name: String,
    #[serde(default)]
    roles: BTreeMap<Role, ImgIn>,
}

// ---------------------------------------------------------------- validation (pure)

/// Ids of the user's own sets: the window makes them as `set-<base36>`.
pub fn valid_set_id(id: &str) -> bool {
    id.strip_prefix("set-").is_some_and(|s| (1..=24).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()))
}

/// A source file name Rust made itself: `src-<a-z0-9>.<cur|ani|png>`, nothing else (no separators, no `..`).
pub fn valid_src_name(file: &str) -> bool {
    let Some(rest) = file.strip_prefix("src-") else { return false };
    let Some((stem, ext)) = rest.rsplit_once('.') else { return false };
    (1..=32).contains(&stem.len())
        && stem.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && matches!(ext, "cur" | "ani" | "png")
}

/// Set name: control characters dropped, trimmed, at most 60 characters.
pub fn clean_name(name: &str) -> Option<String> {
    let s: String = name.chars().filter(|c| !c.is_control()).collect();
    let s: String = s.trim().chars().take(MAX_NAME).collect();
    let s = s.trim_end().to_string();
    (!s.is_empty()).then_some(s)
}

/// Hotspot from the window, clamped to the picture (NaN or negative = 0).
pub fn clamp_hotspot(h: [f64; 2], w: u32, hgt: u32) -> [u32; 2] {
    let c = |v: f64, max: u32| if v.is_finite() && v > 0.0 { (v.round() as u64).min(max.saturating_sub(1) as u64) as u32 } else { 0 };
    [c(h[0], w), c(h[1], hgt)]
}

fn ext_of(name: &str) -> Option<Kind> {
    match name.rsplit_once('.')?.1.to_ascii_lowercase().as_str() {
        "cur" => Some(Kind::Cur),
        "ani" => Some(Kind::Ani),
        "png" => Some(Kind::Png),
        _ => None,
    }
}

fn kind_ext(k: Kind) -> &'static str {
    match k {
        Kind::Cur => "cur",
        Kind::Ani => "ani",
        Kind::Png => "png",
    }
}

// ---------------------------------------------------------------- storage

struct Inner {
    dir: PathBuf,
    data: Data,
    /// imported this run but not saved in a set yet (the draft that uses them may still be open)
    pending: HashSet<String>,
}

static STATE: Mutex<Option<Inner>> = Mutex::new(None);

fn unique() -> String {
    use std::sync::atomic::{AtomicU32, Ordering};
    static N: AtomicU32 = AtomicU32::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0);
    let n = N.fetch_add(1, Ordering::Relaxed);
    format!("{}{}", base36(t), base36(n as u128))
}

fn base36(mut v: u128) -> String {
    let digits = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut s = Vec::new();
    loop {
        s.push(digits[(v % 36) as usize]);
        v /= 36;
        if v == 0 {
            break;
        }
    }
    s.reverse();
    String::from_utf8(s).unwrap_or_default()
}

fn load_data(dir: &Path) -> Data {
    let read = std::fs::read(dir.join("sets.json")).ok().and_then(|b| serde_json::from_slice::<Data>(&b).ok());
    read.unwrap_or_else(|| {
        // first run: start from the size Windows already uses
        #[cfg(windows)]
        let size = win::WinReg::cursors().ok().and_then(|r| r.get_dword("CursorBaseSize")).unwrap_or(32);
        #[cfg(not(windows))]
        let size = 32;
        Data { active: None, size: size.clamp(32, 256), sets: Vec::new(), applied: Vec::new() }
    })
}

impl Inner {
    fn persist(&self) -> Result<(), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let tmp = self.dir.join("sets.json.tmp");
        let json = serde_json::to_vec_pretty(&self.data).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, json).map_err(|e| format!("Set kursor gagal disimpan: {e}"))?;
        std::fs::rename(&tmp, self.dir.join("sets.json")).map_err(|e| format!("Set kursor gagal disimpan: {e}"))
    }

    fn user_set(&self, id: &str) -> Option<&StoredSet> {
        self.data.sets.iter().find(|s| s.id == id)
    }

    /// `active` only if that set still exists.
    fn active(&self) -> Option<String> {
        self.data.active.clone().filter(|id| is_builtin_id(id) || self.user_set(id).is_some())
    }

    fn view(&self) -> CursorState {
        let mut sets = builtin_sets();
        for s in &self.data.sets {
            let roles = s
                .roles
                .iter()
                .map(|(&r, img)| {
                    let out = match parse_builtin_file(&img.file) {
                        Some((ti, br)) => builtin_img(ti, br, img.hotspot),
                        None => ImgOut {
                            file: img.file.clone(),
                            kind: img.kind,
                            hotspot: img.hotspot,
                            w: img.w,
                            h: img.h,
                            preview: std::fs::read(self.dir.join(&img.file)).ok().and_then(|b| preview_of(img.kind, &b)),
                        },
                    };
                    (r, out)
                })
                .collect();
            sets.push(SetOut { id: s.id.clone(), name: s.name.clone(), builtin: false, roles });
        }
        CursorState { sets, active: self.active(), size: self.data.size }
    }

    /// Check one image from the window against Rust's own files.
    fn check_img(&self, role: Role, img: &ImgIn) -> Result<StoredImg, String> {
        let missing = || format!("File kursor untuk \"{}\" tidak ditemukan. Muat ulang filenya.", role.name());
        if parse_builtin_file(&img.file).is_some() {
            return Ok(StoredImg { file: img.file.clone(), kind: Kind::Cur, hotspot: clamp_hotspot(img.hotspot, 32, 32), w: 32, h: 32 });
        }
        if !valid_src_name(&img.file) {
            return Err(missing());
        }
        let kind = ext_of(&img.file).ok_or_else(missing)?;
        let bytes = std::fs::read(self.dir.join(&img.file)).map_err(|_| missing())?;
        let (w, h, own) = inspect(kind, &bytes)?;
        let hotspot = if kind == Kind::Ani { own } else { clamp_hotspot(img.hotspot, w, h) };
        Ok(StoredImg { file: img.file.clone(), kind, hotspot, w, h })
    }

    /// Delete src-* files no saved set uses (except this run's pending imports) and applied-* files the registry no longer uses.
    fn cleanup(&self) {
        let used: HashSet<&str> = self.data.sets.iter().flat_map(|s| s.roles.values().map(|i| i.file.as_str())).collect();
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return };
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let stale = if name.starts_with("src-") {
                !used.contains(name.as_str()) && !self.pending.contains(&name)
            } else if name.starts_with("applied-") {
                !self.data.applied.contains(&name)
            } else {
                false
            };
            if stale {
                let _ = std::fs::remove_file(e.path());
            }
        }
    }

    /// Final file bytes for one role (hotspot and sizes applied) and its extension.
    fn build(&self, img: &StoredImg) -> Result<(Vec<u8>, &'static str), String> {
        if let Some((ti, r)) = parse_builtin_file(&img.file) {
            return Ok((multi_size_cur(&builtin_rgba(ti, r), [scale_hot(img.hotspot[0], 32, 128), scale_hot(img.hotspot[1], 32, 128)]), "cur"));
        }
        if !valid_src_name(&img.file) {
            return Err("Nama file kursor tidak valid.".into());
        }
        let bytes = std::fs::read(self.dir.join(&img.file)).map_err(|_| format!("File kursor {} hilang. Muat ulang filenya.", img.file))?;
        match img.kind {
            Kind::Png => Ok((multi_size_cur(&decode_png(&bytes)?, img.hotspot), "cur")),
            Kind::Cur => Ok((patch_cur_hotspot(&bytes, img.hotspot).ok_or("File .cur tidak valid.")?, "cur")),
            Kind::Ani => {
                ani_first_frame(&bytes).ok_or("File .ani tidak valid.")?;
                Ok((bytes, "ani"))
            }
        }
    }

    /// Roles of a set (built-in or the user's).
    fn roles_of(&self, id: &str) -> Option<BTreeMap<Role, StoredImg>> {
        if let Some(ti) = THEMES.iter().position(|t| t.0 == id) {
            return Some(
                ROLES
                    .iter()
                    .map(|&r| (r, StoredImg { file: builtin_file(THEMES[ti].0, r), kind: Kind::Cur, hotspot: shape_hot(r), w: 32, h: 32 }))
                    .collect(),
            );
        }
        self.user_set(id).map(|s| s.roles.clone())
    }

    fn apply(&mut self, id: &str) -> Result<(), String> {
        let roles = self.roles_of(id).ok_or("Set kursor ini sudah tidak ada.")?;
        if roles.is_empty() {
            return Err("Set ini masih kosong. Pilih file kursor dulu.".into());
        }
        std::fs::create_dir_all(&self.dir).map_err(|e| e.to_string())?;
        let gen = unique();
        let mut files = Vec::new();
        let mut paths = BTreeMap::new();
        let res = (|| {
            for (&r, img) in &roles {
                let (bytes, ext) = self.build(img)?;
                let name = format!("applied-{gen}-{}.{ext}", r.name());
                let path = self.dir.join(&name);
                std::fs::write(&path, bytes).map_err(|e| format!("File kursor gagal ditulis: {e}"))?;
                files.push(name);
                paths.insert(r, path.to_string_lossy().into_owned());
            }
            self.write_system(&apply_values(&paths, self.data.size))
        })();
        if let Err(e) = res {
            for f in &files {
                let _ = std::fs::remove_file(self.dir.join(f));
            }
            return Err(e);
        }
        self.data.applied = files;
        self.data.active = Some(id.to_string());
        self.persist()?;
        self.cleanup();
        Ok(())
    }

    fn reset(&mut self) -> Result<(), String> {
        self.write_system(&default_values(self.data.size))?;
        self.data.applied.clear();
        self.data.active = None;
        self.persist()?;
        self.cleanup();
        Ok(())
    }

    /// Registry, then SPI_SETCURSORS and the load pass.
    #[cfg(windows)]
    fn write_system(&self, vals: &[(String, RegVal)]) -> Result<(), String> {
        let mut reg = win::WinReg::cursors()?;
        write_values(&mut reg, vals)?;
        win::reload(&reg, self.data.size);
        Ok(())
    }
    #[cfg(not(windows))]
    fn write_system(&self, _vals: &[(String, RegVal)]) -> Result<(), String> {
        Err("Kursor kustom hanya untuk Windows.".into())
    }
}

fn with<T>(app: &AppHandle, f: impl FnOnce(&mut Inner) -> Result<T, String>) -> Result<T, String> {
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        let dir = app.path().app_config_dir().map_err(|e| e.to_string())?.join("cursors");
        let data = load_data(&dir);
        *guard = Some(Inner { dir, data, pending: HashSet::new() });
    }
    f(guard.as_mut().expect("cursor state"))
}

// ---------------------------------------------------------------- commands (app/src/pages/cursor.ts)

/// Sets (built-in first), the active one and the size. Reads only; no clean-up here (a draft may be open).
#[tauri::command]
pub async fn cursor_state(app: AppHandle) -> Result<CursorState, String> {
    with(&app, |s| Ok(s.view()))
}

/// Check and store a picked file (base64). The final .cur is built on apply.
#[tauri::command]
pub async fn cursor_import(app: AppHandle, name: String, data: String) -> Result<ImgOut, String> {
    let kind = ext_of(&name).ok_or("Format tidak didukung. Pakai .cur, .ani, atau .png.")?;
    if data.len() > MAX_FILE / 3 * 4 + 8 {
        return Err("File terlalu besar (maksimal 512 KB).".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD.decode(data.trim()).map_err(|_| "File tidak bisa dibaca.")?;
    if bytes.len() > MAX_FILE {
        return Err("File terlalu besar (maksimal 512 KB).".into());
    }
    let (w, h, hotspot) = inspect(kind, &bytes)?;
    with(&app, |s| {
        std::fs::create_dir_all(&s.dir).map_err(|e| e.to_string())?;
        let file = format!("src-{}.{}", unique(), kind_ext(kind));
        std::fs::write(s.dir.join(&file), &bytes).map_err(|e| format!("File gagal disimpan: {e}"))?;
        s.pending.insert(file.clone());
        Ok(ImgOut { file, kind, hotspot, w, h, preview: preview_of(kind, &bytes) })
    })
}

/// Save a user set. Built-in ids are refused; every file must be one Rust made.
#[tauri::command]
pub async fn cursor_save(app: AppHandle, set: SetIn) -> Result<CursorState, String> {
    if is_builtin_id(&set.id) {
        return Err("Set bawaan tidak bisa diubah. Buat salinannya dulu.".into());
    }
    if !valid_set_id(&set.id) {
        return Err("Id set kursor tidak valid.".into());
    }
    let name = clean_name(&set.name).ok_or("Beri nama set dulu.")?;
    with(&app, |s| {
        let roles = set.roles.iter().map(|(&r, img)| s.check_img(r, img).map(|i| (r, i))).collect::<Result<BTreeMap<_, _>, _>>()?;
        for img in roles.values() {
            s.pending.remove(&img.file);
        }
        let stored = StoredSet { id: set.id.clone(), name, roles };
        match s.data.sets.iter_mut().find(|x| x.id == set.id) {
            Some(x) => *x = stored,
            None => s.data.sets.push(stored),
        }
        s.persist()?;
        s.cleanup();
        Ok(s.view())
    })
}

/// Delete a user set; if it is on Windows, the Windows cursors come back first.
#[tauri::command]
pub async fn cursor_delete(app: AppHandle, id: String) -> Result<CursorState, String> {
    if is_builtin_id(&id) {
        return Err("Set bawaan tidak bisa dihapus.".into());
    }
    with(&app, |s| {
        if s.active().as_deref() == Some(id.as_str()) {
            s.reset()?;
        }
        s.data.sets.retain(|x| x.id != id);
        s.persist()?;
        s.cleanup();
        Ok(s.view())
    })
}

/// Put a saved set (built-in or the user's) on Windows.
#[tauri::command]
pub async fn cursor_apply(app: AppHandle, id: String) -> Result<CursorState, String> {
    with(&app, |s| {
        s.apply(&id)?;
        Ok(s.view())
    })
}

/// Back to the Windows Aero cursors.
#[tauri::command]
pub async fn cursor_reset(app: AppHandle) -> Result<CursorState, String> {
    with(&app, |s| {
        s.reset()?;
        Ok(s.view())
    })
}

/// One size for every cursor (CursorBaseSize, 32..256). The active set is rebuilt; otherwise the current cursors reload.
#[tauri::command]
pub async fn cursor_size(app: AppHandle, size: u32) -> Result<CursorState, String> {
    if !(32..=256).contains(&size) {
        return Err("Ukuran kursor harus 32 sampai 256 px.".into());
    }
    with(&app, |s| {
        let old = s.data.size;
        s.data.size = size;
        let res = match s.active() {
            Some(id) => s.apply(&id),
            None => s.write_system(&[("CursorBaseSize".into(), RegVal::Dword(size))]),
        };
        if let Err(e) = res {
            s.data.size = old;
            return Err(e);
        }
        s.persist()?;
        Ok(s.view())
    })
}
