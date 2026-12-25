//! The mouse report and its recording.

use tauri::{AppHandle, Emitter, Manager};

use super::{blocking, Dev};
use crate::{device, rec, report, stats};

/// "Salin laporan": the connected mouse, what the window shows for it, every mouse-like HID device and the driver's own
/// reading, as one text without private data (report.rs). Only reads; gives a text in every state.
#[tauri::command]
pub async fn mouse_report(app: AppHandle, dev: Dev<'_>) -> Result<String, String> {
    let (h, version) = (dev.inner().clone(), app.package_info().version.to_string());
    blocking(move || Ok(report::gather(&h, &version))).await
}

/// The recording of a mouse report (rec.rs): in memory only; has the worker open and read the mouse again so that this is
/// in it. Works without a connected mouse too: the tries to open it are recorded then. One that already runs just goes
/// on. The window hears every change, also when it stops by itself, in the "recording" event, and every button press of
/// any mouse in "mouse-press".
#[tauri::command]
pub async fn record_start(app: AppHandle, dev: Dev<'_>) -> Result<rec::Status, String> {
    let h = dev.inner().clone();
    blocking(move || {
        let Some(number) = rec::start(rec::plugged) else { return Ok(rec::status()) };
        h.send(device::Cmd::Reconnect);
        let st = rec::status();
        let _ = app.emit("recording", &st);
        let a = app.clone();
        let on_press = move |p: &stats::Press| {
            rec::mark(&format!("tombol {}: {}", if p.id.is_empty() { "tanpa id" } else { &p.id }, p.what));
            let _ = a.emit("mouse-press", p);
        };
        stats::watch(number, Box::new(on_press));
        std::thread::spawn(move || {
            // of this recording alone: it may be cancelled and the next one started between two looks
            while rec::status_of(number).state == "recording" {
                std::thread::sleep(std::time::Duration::from_millis(500));
            }
            stats::unwatch(number);
            // stop and cancel tell the window themselves
            let st = rec::status_of(number);
            if matches!(st.ended, Some("time" | "size")) {
                let _ = app.emit("recording", st);
            }
        });
        Ok(st)
    })
    .await
}

/// Ends the recording: the report of `mouse_report`, then what went over. The same text again until `record_cancel`.
#[tauri::command]
pub async fn record_stop(app: AppHandle, dev: Dev<'_>) -> Result<String, String> {
    let (h, version) = (dev.inner().clone(), app.package_info().version.to_string());
    blocking(move || {
        let running = rec::status().state == "recording";
        let text = rec::finish(|| report::gather(&h, &version)).ok_or("Tidak ada rekaman.")?;
        if running {
            let _ = app.emit("recording", rec::status());
        }
        Ok(text)
    })
    .await
}

#[tauri::command]
pub fn record_cancel(app: AppHandle) -> rec::Status {
    rec::cancel();
    let st = rec::status();
    let _ = app.emit("recording", &st);
    st
}

#[tauri::command]
pub fn record_state() -> rec::Status {
    rec::status()
}

/// Saves the text the window shows (the report, with the user's note on top) in Downloads.
#[tauri::command]
pub fn record_save(app: AppHandle, text: String) -> Result<String, String> {
    let dir = app.path().download_dir().map_err(|e| e.to_string())?;
    let path = dir.join(report::file_name());
    std::fs::write(&path, text).map_err(|e| format!("gagal menyimpan: {e}"))?;
    Ok(path.display().to_string())
}

/// The same text on the clipboard, as a file to paste in a chat.
#[tauri::command]
pub async fn report_copy(text: String) -> Result<(), String> {
    blocking(move || report::copy(&text, stats::window())).await
}
