//! What the window can ask for (`invoke` in the frontend), one file per subject.

use std::sync::{Arc, Mutex};

use crate::autoclick;
use crate::device::Handle;

pub mod autoclicker;
pub mod backup;
pub mod history;
pub mod macros;
pub mod mouse;
pub mod popups;
pub mod presets;
pub mod reports;
pub mod settings;

pub type Dev<'a> = tauri::State<'a, Handle>;

pub async fn blocking<T: Send + 'static>(f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f).await.map_err(|e| e.to_string())?
}

pub type AutoCfg = Arc<Mutex<autoclick::Config>>;

/// Every command the window may call. A command missing here does not exist for the window.
pub fn handler() -> impl Fn(tauri::ipc::Invoke<tauri::Wry>) -> bool + Send + Sync + 'static {
    use crate::{cursor, mousetest, update};
    tauri::generate_handler![
        mouse::get_state,
        mouse::supported_mice,
        mouse::refresh,
        mouse::use_mouse,
        mouse::find_mice,
        mouse::save_to_mouse,
        mouse::apply_settings,
        mouse::apply_buttons,
        mouse::export_profile,
        settings::get_prefs,
        settings::set_autostart,
        settings::set_tray_shows,
        popups::set_osd,
        popups::set_osd_sound,
        popups::set_sound_master,
        popups::set_osd_volume,
        popups::set_osd_look,
        reports::mouse_report,
        reports::record_start,
        reports::record_stop,
        reports::record_cancel,
        reports::record_state,
        reports::record_save,
        reports::report_copy,
        mousetest::mouse_test_start,
        mousetest::mouse_test_stop,
        popups::test_osd_sound,
        popups::set_notify_cfg,
        mouse::reset_mouse,
        backup::export_app_settings,
        backup::import_app_settings,
        settings::open_donate,
        settings::open_old_version,
        backup::reset_app,
        backup::clear_data,
        presets::delete_presets,
        popups::preview_popup,
        settings::set_lang,
        popups::set_notify,
        presets::save_preset,
        presets::add_preset,
        presets::delete_preset,
        presets::apply_preset,
        presets::set_rules,
        presets::open_apps,
        history::battery_info,
        settings::set_feature,
        settings::set_remind_at,
        history::undo_list,
        history::undo_clear,
        history::set_undo_keep,
        history::undo_restore,
        history::usage_stats,
        autoclicker::set_autoclick,
        autoclicker::set_ac_badge,
        autoclicker::pick_position,
        autoclicker::onboard_autoclick,
        autoclicker::onboard_remove,
        mouse::apply_light,
        mouse::set_profile,
        mouse::mouse_screen,
        mouse::set_mouse_screen,
        macros::save_macros,
        macros::bind_macro,
        macros::set_pc_macros,
        cursor::cursor_state,
        cursor::cursor_import,
        cursor::cursor_save,
        cursor::cursor_delete,
        cursor::cursor_apply,
        cursor::cursor_reset,
        cursor::cursor_size,
        update::update_ready,
        update::update_install,
        update::update_info,
        update::check_update,
        settings::set_update_prefs
    ]
}
