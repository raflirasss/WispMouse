//! Language for what Rust shows itself (tray menu and tooltip, popups). The window does its own (i18n.ts);
//! it tells us the choice through `set_lang`. Texts are written in Indonesian and looked up here for English.

use std::collections::HashMap;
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
        "Ada masalah, buka Wispmouse" => "Something is wrong, open Wispmouse",
        "Tombol macro tidak diubah" => "Macro buttons were not changed",
        "Simpan macro dulu di tab Macro" => "Save the macro on the Macro tab first",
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

/// A driver's message in the chosen language, from the window's own list (its i18n.ts reads the same file). None: this
/// message, or a part of it, is not in the list. Read anew for each call: only an error in the tray needs it.
pub fn message(s: &str) -> Option<String> {
    if !is_en() {
        return Some(s.into());
    }
    look_up(s, &serde_json::from_str(include_str!("../../src/i18n-drivers.json")).ok()?)
}

fn look_up(s: &str, list: &HashMap<String, String>) -> Option<String> {
    if let Some(en) = list.get(s) {
        return Some(en.clone());
    }
    // the one that says most; what stands at a "{}" may be a message too, or a number or a name
    if let Some((_, en, found)) = list.iter().filter_map(|(k, en)| Some((k, en, at_holes(k, s)?))).max_by_key(|m| m.0.len()) {
        let mut parts = en.split("{}");
        let mut out = parts.next().unwrap_or_default().to_string();
        for (hole, part) in found.into_iter().zip(parts) {
            let name = out.ends_with('"'); // in quotes: a name the user gave
            out += &(if name { None } else { look_up(hole, list) }).unwrap_or_else(|| hole.into());
            out += part;
        }
        return Some(out);
    }
    let both = |cut: &str| s.split_once(cut).and_then(|(a, b)| Some(format!("{}{cut}{}", look_up(a, list)?, look_up(b, list)?)));
    ["; ", ". ", ": "].into_iter().find_map(both).or_else(|| Some(look_up(s.strip_suffix('.')?, list)? + "."))
}

/// What `s` has at each "{}" of `key`; None when it does not fit.
fn at_holes<'a>(key: &str, s: &'a str) -> Option<Vec<&'a str>> {
    let (first, others) = key.split_once("{}")?;
    let mut rest = s.strip_prefix(first)?;
    let mut parts = others.split("{}").peekable();
    let mut out = Vec::new();
    while let Some(p) = parts.next() {
        let at = if parts.peek().is_some() { rest.find(p)? } else { rest.strip_suffix(p)?.len() };
        out.push(&rest[..at]);
        rest = &rest[at + p.len()..];
    }
    Some(out)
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

    #[test]
    fn translates_driver_messages() {
        let _alone = LANG_IN_TESTS.lock();
        set("en");
        let en = |s: &str| message(s).unwrap_or_default();
        assert_eq!(en("koneksi terputus: membaca device gagal (kode 1167)"), "connection lost: reading the device failed (code 1167)");
        assert_eq!(en("gagal membuka receiver 1D57:FA60: membuka device gagal (kode 5)"), "could not open receiver 1D57:FA60: opening the device failed (code 5)");
        assert_eq!(en("koneksi terputus."), "connection lost.");
        assert_eq!(message("pesan yang tidak ada di daftar"), None);
        set("id");
        assert_eq!(en("koneksi terputus"), "koneksi terputus");
    }
}
