//! The autoclicker: the one in the app, its badge, and the one stored in the mouse.

use tauri::{AppHandle, Manager};

use super::macros::{upload_pool, DEFAULT_ACTIONS, ONBOARD_SLOT};
use super::mouse::need;
use super::settings::{prefs_view, PrefsView};
use super::{blocking, AutoCfg};
use crate::device::{self, Cmd, Handle};
use crate::prefs::{self, Store};
use crate::{autoclick, indicator, osd, protocol};

#[tauri::command]
pub fn set_autoclick(app: AppHandle, cfg: autoclick::Config) -> Result<PrefsView, String> {
    cfg.validate()?;
    app.state::<Store>().get().pc_macros.clash(&cfg)?;
    *app.state::<AutoCfg>().lock().unwrap() = cfg.clone();
    app.state::<Store>().update(|p| p.autoclick = cfg);
    Ok(prefs_view(&app))
}

/// Gives the user 3 seconds to point at a spot, then returns the cursor position.
#[tauri::command]
pub async fn pick_position() -> Result<(i32, i32), String> {
    blocking(|| {
        std::thread::sleep(std::time::Duration::from_secs(3));
        let mut p = windows_sys::Win32::Foundation::POINT { x: 0, y: 0 };
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p) };
        Ok((p.x, p.y))
    })
    .await
}

/// Onboard autoclicker: puts the click macro in slot 10 (uploaded together with the saved user macros)
/// and binds it to `button` (1 right, 2 middle, 3 back, 4 forward) in hold or toggle mode.
#[tauri::command]
pub async fn onboard_autoclick(app: AppHandle, button: usize, click: u8, period_ms: u16, hold: bool) -> Result<device::State, String> {
    if !protocol::REMAPPABLE.contains(&button) || ![1, 2, 4].contains(&click) || period_ms > 510 {
        return Err("pengaturan autoclicker onboard tidak valid".into());
    }
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        need(&dev, |c| c.onboard_autoclick)?;
        let st = dev.snapshot();
        let (Some(mut buttons), Some(c)) = (st.buttons, st.caps) else { return Err("Belum ada data tombol dari mouse.".into()) };
        let cfg = prefs::Onboard { button, click, period_ms, hold };
        upload_pool(&dev, &c, None, &app.state::<Store>().get().macros, Some(&cfg))?;
        // only one button carries the autoclicker: any other binding to slot 10 goes back to its default
        for i in protocol::REMAPPABLE {
            if buttons[i][0] == 0x70 && buttons[i][1] == ONBOARD_SLOT {
                buttons[i] = DEFAULT_ACTIONS[i];
            }
        }
        let mode = if hold { protocol::MACRO_MODE_HOLD } else { protocol::MACRO_MODE_TOGGLE };
        buttons[button] = protocol::macro_binding(ONBOARD_SLOT, mode, 1);
        let st = dev.call(move |r| Cmd::ApplyButtons(buttons, None, r))?;
        app.state::<Store>().update(|p| p.onboard = Some(cfg));
        Ok(st)
    })
    .await
}

/// Takes the onboard autoclicker off its button (the button gets its default action back).
#[tauri::command]
pub async fn onboard_remove(app: AppHandle) -> Result<device::State, String> {
    blocking(move || {
        let dev = app.state::<Handle>().inner().clone();
        need(&dev, |c| c.onboard_autoclick)?;
        let Some(mut buttons) = dev.snapshot().buttons else { return Err("Belum ada data tombol dari mouse.".into()) };
        for i in protocol::REMAPPABLE {
            if buttons[i][0] == 0x70 && buttons[i][1] == ONBOARD_SLOT {
                buttons[i] = DEFAULT_ACTIONS[i];
            }
        }
        let st = dev.call(move |r| Cmd::ApplyButtons(buttons, None, r))?;
        app.state::<Store>().update(|p| p.onboard = None);
        Ok(st)
    })
    .await
}

/// The AUTO badge (Autoclicker tab): on or off, and its spot. Shows a sample there for a moment.
#[tauri::command]
pub fn set_ac_badge(app: AppHandle, enabled: bool, pos: String) -> Result<PrefsView, String> {
    if !osd::POSITIONS.contains(&pos.as_str()) {
        return Err("posisi tidak valid".into());
    }
    app.state::<Store>().update(|p| {
        p.ac_indicator = enabled;
        p.ac_badge_pos = pos.clone();
    });
    indicator::configure(enabled, &pos);
    if enabled {
        indicator::sample();
    }
    Ok(prefs_view(&app))
}
