//! Language for what Rust shows itself (tray menu and tooltip, popups). The window does its own (i18n.ts);
//! it tells us the choice through `set_lang`. Texts are written in Indonesian and looked up here for English.

use std::sync::atomic::{AtomicBool, Ordering};

static EN: AtomicBool = AtomicBool::new(true); // English by default; Settings can switch to Indonesian

pub fn set(lang: &str) {
    EN.store(lang == "en", Ordering::Relaxed);
}

pub fn is_en() -> bool {
    EN.load(Ordering::Relaxed)
}

/// The text in the chosen language (Indonesian in, English out when English is on).
pub fn t(id: &'static str) -> &'static str {
    if !is_en() {
        return id;
    }
    match id {
        // tray
        "App SPIRIT resmi sedang terbuka" => "Official SPIRIT app is open",
        "App SPIRIT Pro resmi sedang terbuka" => "Official SPIRIT Pro app is open",
        "App resmi mouse sedang terbuka" => "The mouse's official app is open",
        "Mouse tidak terhubung" => "Mouse not connected",
        "Nyalakan mouse-mu" => "Turn on your mouse",
        "Minggu lalu" => "Last week",
        "= 1 lebar layar" => "= 1 screen width",
        "lewat kabel USB" => "over the USB cable",
        "lewat dock / charger" => "on the dock / charger",
        "angkat dari dock supaya baterai awet" => "lift it off the dock to spare the battery",
        "klik" => "clicks",
        "Hari ini" => "Today",
        "Menghitung perkiraan…" => "Calculating the estimate…",
        "hari" => "days",
        "jam" => "h",
        "< 1 jam" => "< 1 h",
        "lagi" => "left",
        "Baterai" => "Battery",
        "Mengisi daya" => "Charging",
        "Stage DPI" => "DPI stage",
        "Preset" => "Presets",
        "Angka di ikon tray" => "Number on the tray icon",
        "Jalankan saat Windows mulai" => "Start with Windows",
        "Buka pengaturan…" => "Open settings…",
        "Keluar" => "Quit",
        "Restart & update" => "Restart & update",
        "Kabel USB" => "USB cable",
        // popups
        "Baterai penuh" => "Battery full",
        "kabel boleh dicabut" => "you can unplug it",
        "Baterai lemah" => "Battery low",
        "segera isi daya" => "charge it soon",
        "Hemat baterai" => "Battery saver",
        "Jangan lupa ngecas" => "Don't forget to charge",
        "taruh di dock malam ini" => "put it on the dock tonight",
        "Profil aplikasi" => "App profile",
        "Setting semula" => "Back to your settings",
        "Popup info" => "Info popup",
        "Aktif" => "On",
        "siap dipasang" => "ready to install",
        "tersedia" => "available",
        "Contoh" => "Sample",
        "tahan" => "hold",
        "dtk" => "s",
        "tiap" => "every",
        "lepas" => "release",
        "contoh" => "sample",
        "Mulai dalam" => "Starts in",
        "ditahan" => "held down",
        "Klik kiri" => "Left button",
        "Klik kanan" => "Right button",
        "Klik tengah" => "Middle button",
        "Samping belakang" => "Side back",
        "Samping depan" => "Side front",
        "Mouse terhubung" => "Mouse connected",
        "Berhenti mengisi" => "Charging stopped",
        "Sudah cukup terisi" => "Charged enough",
        "Masih di dock" => "Still on the dock",
        "angkat supaya baterai awet" => "take it off to spare the battery",
        "Mouse terputus" => "Mouse disconnected",
        "dongle atau kabel dicabut" => "dongle or cable unplugged",
        _ => id,
    }
}

/// Tests run side by side, the language is one for all: hold this while a test depends on it.
#[cfg(test)]
pub static LANG_IN_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_language() {
        let _alone = LANG_IN_TESTS.lock();
        set("en");
        assert_eq!(t("Keluar"), "Quit");
        assert_eq!(t("tidak ada di tabel"), "tidak ada di tabel");
        set("id");
        assert_eq!(t("Keluar"), "Keluar");
    }
}
