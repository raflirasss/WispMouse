//! The popup's colours: the window's theme, or the built-in look.

use super::*;

/// The popup's colours as `#rrggbb` strings, sent by the window (`set_osd_look`) already resolved for the theme and
/// mode in use. Without one the popup has the built-in look.
#[derive(serde::Serialize, serde::Deserialize, Clone, Debug, PartialEq)]
pub struct OsdLook {
    pub bg: String,
    pub edge: String,
    pub dim: String,
    pub muted: String,
    pub text: String,
    pub accent: String,
    pub red: String,
    pub cyan: String,
    pub amber: String,
    pub light: bool,
}

/// Colours in use, as GDI values.
#[derive(Clone, Copy)]
pub(crate) struct Pal {
    pub(crate) bg: COLORREF,
    pub(crate) edge: COLORREF,
    pub(crate) dim: COLORREF,
    pub(crate) muted: COLORREF,
    pub(crate) text: COLORREF,
    /// the shine on a battery and the bolt
    pub(super) white: COLORREF,
    /// what a flash mixes towards: lighter in the dark look, darker (the text colour) in the light one
    pub(super) flash: COLORREF,
    pub(crate) accent: COLORREF,
    pub(super) red: COLORREF,
    pub(super) cyan: COLORREF,
    pub(super) amber: COLORREF,
}

pub(super) const WHITE: COLORREF = rgb(255, 255, 255);

/// The "wispmouse" theme (theme-wispmouse.css), for popups shown before the window ever sent its own look.
pub(super) const DARK: Pal = Pal {
    bg: rgb(0x1a, 0x1d, 0x22),
    edge: rgb(0x43, 0x49, 0x52),
    dim: rgb(0x87, 0x8e, 0x99),
    muted: rgb(0xa4, 0xab, 0xb5),
    text: rgb(0xe9, 0xec, 0xf0),
    white: WHITE,
    flash: WHITE,
    accent: rgb(0x7c, 0xc0, 0xff),
    red: rgb(0xf2, 0x8b, 0x82),
    cyan: rgb(0x7c, 0xc0, 0xff),
    amber: rgb(0xf2, 0xc1, 0x4e),
};

pub(super) const LIGHT: Pal = Pal {
    bg: rgb(0xf4, 0xf8, 0xfb),
    edge: rgb(0x7f, 0x88, 0x92),
    dim: rgb(0x56, 0x67, 0x7c),
    muted: rgb(0x3f, 0x50, 0x67),
    text: rgb(0x1b, 0x27, 0x33),
    white: WHITE,
    flash: rgb(0x1b, 0x27, 0x33),
    accent: rgb(0x1f, 0x4e, 0x7d),
    red: rgb(0xa8, 0x32, 0x2d),
    cyan: rgb(0x1f, 0x5f, 0xa8),
    amber: rgb(0x8a, 0x5a, 0x00),
};

pub(super) fn built_in(light: bool) -> Pal {
    if light { LIGHT } else { DARK }
}

/// Windows' app mode (Settings > Personalisation > Colours); light when it was never chosen, like Windows itself.
pub(super) fn windows_light() -> bool {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name) = (wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"), wide("AppsUseLightTheme"));
    let (mut v, mut len) = (1u32, 4u32);
    let r = unsafe { RegGetValueW(HKEY_CURRENT_USER, key.as_ptr(), name.as_ptr(), RRF_RT_REG_DWORD, std::ptr::null_mut(), &mut v as *mut u32 as _, &mut len) };
    r != 0 || v != 0
}

/// No look from the window yet: each popup takes the built-in one for the Windows mode of that moment.
pub(super) static BUILT_IN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

pub(super) static PAL: Mutex<Pal> = Mutex::new(DARK);

pub(crate) fn pal() -> Pal {
    *PAL.lock().unwrap_or_else(|e| e.into_inner())
}

pub(super) fn hex(s: &str) -> Option<COLORREF> {
    let h = s.strip_prefix('#')?;
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    Some(rgb(b(0)?, b(2)?, b(4)?))
}

/// `Err` names the colour that is not `#rrggbb`.
pub fn check_look(l: &OsdLook) -> Result<(), String> {
    for (n, v) in [("bg", &l.bg), ("edge", &l.edge), ("dim", &l.dim), ("muted", &l.muted), ("text", &l.text), ("accent", &l.accent), ("red", &l.red), ("cyan", &l.cyan), ("amber", &l.amber)] {
        hex(v).ok_or_else(|| format!("warna {n} harus #rrggbb"))?;
    }
    Ok(())
}

/// Draws the next popups with this look (`None` = the built-in one). A colour that does not parse is the built-in one.
pub fn set_look(look: Option<&OsdLook>) {
    let p = match look {
        None => built_in(windows_light()),
        Some(l) => {
            let c = |v: &str, d: COLORREF| hex(v).unwrap_or(d);
            let d = built_in(l.light);
            let text = c(&l.text, d.text);
            Pal {
                bg: c(&l.bg, d.bg),
                edge: c(&l.edge, d.edge),
                dim: c(&l.dim, d.dim),
                muted: c(&l.muted, d.muted),
                text,
                white: WHITE,
                flash: if l.light { text } else { WHITE },
                accent: c(&l.accent, d.accent),
                red: c(&l.red, d.red),
                cyan: c(&l.cyan, d.cyan),
                amber: c(&l.amber, d.amber),
            }
        }
    };
    BUILT_IN.store(look.is_none(), std::sync::atomic::Ordering::Relaxed);
    *PAL.lock().unwrap_or_else(|e| e.into_inner()) = p;
}
