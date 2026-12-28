#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod autoclick;
mod commands;
mod cursor;
mod device;
mod driver;
mod hid;
mod history;
mod i18n;
mod indicator;
mod osd;
mod mousetest;
mod pcmacro;
mod prefs;
mod protocol;
mod rec;
#[cfg(test)]
mod replay;
mod report;
mod sound;
mod startup;
mod stats;
mod tray;
mod undo;
mod update;
mod watch;
mod winutil;

use std::sync::Arc;

use tauri::{AppHandle, Manager, RunEvent, WebviewUrl, WebviewWindowBuilder};
use tauri_plugin_autostart::MacosLauncher;

/// Passed by the autostart entry: start silently in the tray.
const BACKGROUND_ARG: &str = "--background";

/// Started by Windows, not by the user: no window may show up by itself.
pub fn in_background() -> bool {
    std::env::args().any(|a| a == BACKGROUND_ARG)
}

/// The settings window is created on demand and destroyed on close, so WebView2 only uses
/// memory while it is open.
pub fn open_settings(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("settings") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
        return;
    }
    let _ = WebviewWindowBuilder::new(app, "settings", WebviewUrl::App("index.html".into()))
        .title("Wispmouse")
        // own title bar inside the page header (drag, minimize, maximize, close in index.html);
        // Windows still gives the undecorated window its shadow, rounded corners and resize edges
        .decorations(false)
        .inner_size(960.0, 700.0)
        .min_inner_size(840.0, 620.0)
        .build();
}

fn main() {
    // `--dell-guard <pid> <marker>`: the Dell button guard (no window, tray, single instance or prefs), then quits
    if driver::dell::guard_main() {
        return;
    }
    let had_old_autostart = startup::migrate_from_spirit_tray();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, args, _cwd| {
            // started again while it runs: the user wants the window, Windows' own start does not
            if !args.iter().any(|a| a == BACKGROUND_ARG) {
                open_settings(app);
            }
        }))
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_autostart::init(MacosLauncher::LaunchAgent, Some(vec![BACKGROUND_ARG])))
        .invoke_handler(commands::handler())
        .setup(move |app| startup::setup(app, had_old_autostart))
        .build(tauri::generate_context!())
        .expect("failed to build app");

    // Closing the settings window must not quit: the app lives in the tray until "Keluar".
    app.run(|app, e| match e {
        RunEvent::ExitRequested { api, code, .. } if code.is_none() => api.prevent_exit(),
        RunEvent::Exit => {
            autoclick::quit();
            pcmacro::quit();
            app.state::<Arc<stats::Stats>>().save()
        }
        _ => {}
    });
}

#[cfg(test)]
mod guard_tests {
    /// The Dell guard (`wispmouse.exe --dell-guard ..`) returns before anything else runs: no Tauri, single instance,
    /// autostart, tray or prefs. A normal start (as this test run) is not the guard.
    #[test]
    fn dell_guard_runs_before_the_app() {
        assert!(!crate::driver::dell::guard_main());
        let src = include_str!("main.rs");
        let body = &src[src.find("\nfn main() {").unwrap()..];
        let guard = body.find("driver::dell::guard_main()").unwrap();
        for later in ["migrate_from_spirit_tray()", "tauri::Builder", "single_instance", "autostart"] {
            assert!(body.find(later).unwrap() > guard, "{later}");
        }
    }
}
