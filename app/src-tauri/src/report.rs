//! "Salin laporan": one plain text with what we need to add an undetected mouse or a missing feature.
//! Built from State, HID descriptors (query-only access) and the driver's own read-only `diagnose`. No serial number,
//! unit id, device path, Windows user name, profile name, macro content or app rule goes into it.

use serde_json::Value;

use crate::device::{Handle, Round, State, Tried, NO_DIAGNOSE};
use crate::driver::{self, SeenDevice};

/// The whole text stays below this many characters, so it fits in a chat message.
const MAX: usize = 30_000;
/// Longest share of the connect round, the device list and the driver's own report.
const MAX_ROUND: usize = 4_000;
const MAX_DEVICES: usize = 9_000;
const MAX_DIAGNOSE: usize = 12_000;
/// Longest free text (error, name) taken over from elsewhere.
const MAX_TEXT: usize = 500;

/// Reads everything and builds the text. Waits for the HID worker, so not on the window's thread.
pub fn gather(dev: &Handle, version: &str) -> String {
    let st = dev.snapshot();
    // the worker refuses too when the official app runs or nothing is open
    let diagnose = if st.connected && !st.official_app { Some(dev.report()) } else { None };
    // after diagnose: what it found out about the mouse (asleep, gone) is in State by now
    let st = if diagnose.is_some() { dev.snapshot() } else { st };
    let (date, min) = crate::winutil::local_now();
    let mut head = format!("Laporan Wispmouse {version}\nWindows: {}\nTanggal: {date} {:02}:{:02}\n", windows_version(), min / 60, min % 60);
    if let Some(at) = crate::device::last_crash() {
        head += &format!("Pembaca mouse pernah berhenti karena error di {at}, lalu mulai lagi sendiri.\n");
    }
    let text = build(&head, &st, &driver::seen(crate::hid::present_ids()), &dev.round(), diagnose);
    clean(&text)
}

/// Puts the finished text on the clipboard as a file: too long for many chats as text, and pasting a file attaches it.
/// The file has to stay for the paste, so the ones of earlier days go when the next is made.
pub fn copy(text: &str, owner: isize) -> Result<(), String> {
    let dir = std::env::temp_dir().join("wispmouse-laporan");
    std::fs::create_dir_all(&dir).map_err(|e| format!("gagal menyimpan: {e}"))?;
    let day = std::time::Duration::from_secs(24 * 3600);
    for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
        if f.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|age| age > day)) {
            let _ = std::fs::remove_file(f.path());
        }
    }
    let path = dir.join(file_name());
    std::fs::write(&path, text).map_err(|e| format!("gagal menyimpan: {e}"))?;
    crate::winutil::copy_file(&path, owner)
}

pub fn file_name() -> String {
    format!("wispmouse-{}-{}.txt", if crate::i18n::is_en() { "report" } else { "laporan" }, crate::history::now())
}

/// `scrub` with this computer's names.
pub fn clean(text: &str) -> String {
    scrub(text, &[std::env::var("USERNAME").unwrap_or_default(), std::env::var("COMPUTERNAME").unwrap_or_default()])
}

fn build(head: &str, st: &State, devices: &[SeenDevice], round: &Round, diagnose: Option<Result<String, String>>) -> String {
    let mut out = String::from(head);
    out += &mouse_part(st, devices);
    out += &shown_part(st);
    out += &clip(&round_part(round), MAX_ROUND);
    out += &clip(&devices_part(st, devices), MAX_DEVICES);
    out += "\n== Bacaan driver ==\n";
    out += &match diagnose {
        None if st.official_app => "Dilewati: aplikasi resmi mouse sedang terbuka.\n".into(),
        None => "Dilewati: tidak ada mouse yang terhubung.\n".into(),
        Some(Ok(t)) => clip(&t, MAX_DIAGNOSE) + "\n",
        Some(Err(e)) if e == NO_DIAGNOSE => "Driver ini tidak punya bacaan tambahan.\n".into(),
        Some(Err(e)) => format!("GAGAL: {}\n", clip(&e, MAX_TEXT)),
    };
    clip(&out, MAX)
}

fn yes(b: bool) -> &'static str {
    if b { "ya" } else { "tidak" }
}

fn mouse_part(st: &State, devices: &[SeenDevice]) -> String {
    let mut out = String::from("\n== Mouse ==\n");
    out += &format!("Terhubung: {}, menjawab: {}, aplikasi resmi terbuka: {}\n", yes(st.connected), yes(st.responding), yes(st.official_app));
    if let Some(e) = &st.error {
        out += &format!("Error: {}\n", clip(e, MAX_TEXT));
    }
    if !st.mice.is_empty() {
        let list = st.mice.iter().map(|m| format!("{} ({}{}{})", m.name, m.driver, if m.active { ", dipakai" } else { "" }, if m.answers { "" } else { ", tidak menjawab" }));
        out += &format!("Mouse yang nyambung: {}\n", list.collect::<Vec<_>>().join("; "));
    }
    let Some(c) = &st.caps else {
        return out + "Belum ada mouse yang dikenali.\n";
    };
    if !st.connected {
        out += "Data di bawah dari mouse yang terakhir dikenali.\n";
    }
    let ids: Vec<String> = devices.iter().map(|d| (d.vid, d.pid)).filter(|id| c.usb_ids.contains(id)).map(|(v, p)| format!("{v:04X}:{p:04X}")).collect();
    // State does not hold which of the driver's ids is the open one
    let ids = if ids.is_empty() { "tidak ada yang tercolok dari daftar driver ini".into() } else { ids.join(", ") };
    out += &format!("Driver: {} ({})\nVID:PID milik driver ini yang tercolok: {ids}\n", c.id, c.name);
    out += &format!("Sudah dites di mouse asli: {}, model tidak dikenal: {}\n", yes(c.verified), yes(st.unknown_model));
    out += &format!("Koneksi: {}, kabel: {}\n", st.mode.as_deref().unwrap_or("?"), yes(st.cable));
    out += &match &st.battery {
        _ if st.battery_none => "Baterai: mouse ini tidak punya\n".into(),
        None => "Baterai: tidak terbaca\n".into(),
        Some(b) => {
            let level = b.percent.map_or("?".into(), |p| format!("{p}%"));
            let age = b.percent.map_or(String::new(), |_| format!(", level dibaca {} detik lalu, level lama: {}", b.at.0.elapsed().as_secs(), yes(b.stale)));
            format!("Baterai: {level}, mengisi: {}{age}\n", yes(st.charging()))
        }
    };
    out += &match &st.firmware {
        None => "Firmware: tidak terbaca\n".into(),
        Some(f) => clip(&format!("Model: {}, nama: {}, firmware mouse: {}, receiver: {}, DPI maks: {}", st.model_name(), if f.name.trim().is_empty() { c.name } else { &f.name }, or_dash(&f.mouse), or_dash(&f.receiver), st.told_max_dpi().map_or("-".into(), |d| d.to_string())), MAX_TEXT) + "\n",
    };
    out
}

fn or_dash(s: &str) -> &str {
    if s.is_empty() { "-" } else { s }
}

fn json(v: &impl serde::Serialize) -> String {
    serde_json::to_string(v).unwrap_or_else(|e| format!("({e})"))
}

fn raw(b: &[crate::protocol::Button; 8]) -> String {
    b.iter().map(|b| b.iter().map(|x| format!("{x:02X}")).collect::<String>()).collect::<Vec<_>>().join(" ")
}

fn shown_part(st: &State) -> String {
    let mut out = String::from("\n== Yang ditampilkan aplikasi ==\n");
    let none = || "tidak terbaca".to_string();
    out += &format!("Setting: {}\n", st.settings.as_ref().map_or_else(none, json));
    out += &format!("Tombol: {}\n", st.buttons.as_ref().map_or_else(none, raw));
    out += &format!("Lampu: {}\n", st.light.as_ref().map_or_else(none, json));
    out += &format!("Profil aktif: {}\n", st.profile.map_or("-".into(), |p| p.to_string()));
    if let Some(s) = &st.stored {
        // never `s.name`: the user wrote it
        out += &format!("Profil tersimpan: aktif {}, G-Shift {}\n", json(&s.enabled), raw(&s.gshift));
    }
    out += &format!("Batas khusus mouse ini: {}\n", st.limits.as_ref().map_or("-".into(), json));
    if let Some(c) = &st.caps {
        out += &caps_part(&serde_json::to_value(c).unwrap_or_default());
    }
    out
}

/// Every field of the caps in short: what is on, what is off, the numbers and what the lists hold. Read from the
/// serialized form, so a new field shows up by itself.
fn caps_part(caps: &Value) -> String {
    let (mut on, mut off, mut num) = (Vec::new(), Vec::new(), Vec::new());
    for (k, v) in caps.as_object().into_iter().flatten() {
        match v {
            _ if ["id", "name", "models", "verified", "official_app"].contains(&k.as_str()) => {}
            Value::Bool(true) => on.push(k.clone()),
            Value::Bool(false) | Value::Null => off.push(k.clone()),
            Value::Array(a) if a.is_empty() => off.push(k.clone()),
            // the extras by key; the button choices are a long list of labels
            Value::Array(a) if k == "extras" => num.push(format!("extras=[{}]", a.iter().filter_map(|e| e["key"].as_str()).collect::<Vec<_>>().join(","))),
            Value::Array(a) if k == "button_actions" => num.push(format!("button_actions={} pilihan", a.len())),
            v => num.push(format!("{k}={v}")),
        }
    }
    format!("Fitur nyala: {}\nFitur mati atau kosong: {}\nNilai fitur: {}\n", on.join(", "), off.join(", "), num.join(", "))
}

/// What the latest connect round did with each driver that has something plugged in.
fn round_part(round: &Round) -> String {
    let mut out = String::from("\n== Percobaan membuka ==\n");
    let Some(tries) = round else {
        return out + "Belum ada percobaan.\n";
    };
    if tries.is_empty() {
        out += "Tidak ada driver yang cocok dengan perangkat yang tercolok.\n";
    }
    for t in tries {
        let result = match t.result {
            Tried::Ok => "berhasil dibuka".into(),
            Tried::Failed => "gagal dibuka".into(),
            Tried::Absent => "tidak menemukan mouse-nya".into(),
            Tried::Blocked(app) => format!("tidak dicoba, aplikasi resmi {app} sedang terbuka"),
            Tried::NotAsked => "tercolok tapi tidak dicoba, mouse lain sudah dibuka".into(),
        };
        let why = match (&t.error, t.result) {
            (Some(e), _) => format!(": {}", clip(e, MAX_TEXT)),
            (None, Tried::Failed) => " (driver tidak memberi alasan)".into(),
            _ => String::new(),
        };
        out += &format!("{}: {result}{why} [{} detik lalu]\n", t.driver, t.at.elapsed().as_secs());
    }
    out
}

fn devices_part(st: &State, devices: &[SeenDevice]) -> String {
    let mut out = String::from("\n== Perangkat HID (mouse, atau punya jalur khusus pabrik) ==\n");
    let all = driver::caps_all();
    let mut n = 0;
    for d in devices {
        let id = (d.vid, d.pid);
        let by: Vec<&str> = all.iter().filter(|c| c.usb_ids.contains(&id)).map(|c| c.id).collect();
        if by.is_empty() && !driver::worth_listing(d) {
            continue;
        }
        n += 1;
        let open = st.caps.as_ref().filter(|c| st.connected && c.usb_ids.contains(&id));
        let status = if crate::device::never_opened(id) {
            "sengaja tidak dibuka".into()
        } else if let Some(c) = open {
            format!("dipakai driver {}, atau jalur lain dari mouse itu", c.id)
        } else if by.is_empty() {
            "belum ada di daftar driver".into()
        } else {
            format!("ada di daftar driver ({}), tidak sedang dibuka", by.join(", "))
        };
        out += &driver::device_lines(d, &status);
    }
    if n == 0 {
        out += "(tidak ada)\n";
    }
    if st.connected && st.unknown_model {
        out += "\nMouse yang terhubung dikenali dari protokolnya, jadi bisa tertulis \"belum ada di daftar driver\".\n";
    }
    out
}

/// At most `max` characters, with a note when something was left out.
fn clip(s: &str, max: usize) -> String {
    const CUT: &str = " [dipotong]";
    if s.chars().count() <= max {
        return s.into();
    }
    s.chars().take(max - CUT.len()).collect::<String>() + CUT
}

/// Takes out what a free text (an error, a product name) might carry: device paths, the folder name after `\Users\`
/// and `names` (Windows user and computer) as whole words. Never makes the text longer than `MAX`.
fn scrub(text: &str, names: &[String]) -> String {
    let mut out = replace_after(text, r"\\?\", |c| c.is_whitespace() || c == '"', true);
    // a path without its prefix still holds the instance part, where a USB serial number stands
    for mark in ["hid#", "usb#", r"hid\vid_", r"usb\vid_"] {
        out = replace_after(&out, mark, |c| c.is_whitespace() || c == '"', true);
    }
    out = replace_after(&out, r"\users\", |c| "\\/\"\n".contains(c), false);
    out = replace_after(&out, "/users/", |c| "\\/\"\n".contains(c), false);
    for n in names.iter().filter(|n| n.chars().count() >= 3) {
        out = replace_word(&out, n);
    }
    clip(&out, MAX)
}

const GONE: &str = "***";

/// Replaces what follows each `mark` (ASCII, any case) up to the first `end` character; `whole`: the mark too.
fn replace_after(text: &str, mark: &str, end: impl Fn(char) -> bool, whole: bool) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(i) = rest.to_ascii_lowercase().find(mark) {
        let from = i + mark.len();
        out += &rest[..if whole { i } else { from }];
        out += GONE;
        rest = &rest[from..];
        rest = &rest[rest.find(&end).unwrap_or(rest.len())..];
    }
    out + rest
}

fn replace_word(text: &str, word: &str) -> String {
    let (low, word) = (text.to_ascii_lowercase(), word.to_ascii_lowercase());
    let (mut out, mut at) = (String::new(), 0);
    for (i, _) in low.match_indices(&word) {
        let end = i + word.len();
        let inside = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric());
        if inside(text[..i].chars().next_back()) || inside(text[end..].chars().next()) {
            continue;
        }
        out += &text[at..i];
        out += GONE;
        at = end;
    }
    out + &text[at..]
}

/// Build number and release name from the registry, e.g. "build 26100.2314 (24H2)".
fn windows_version() -> String {
    let build = reg_text("CurrentBuild").unwrap_or_else(|| "?".into());
    let ubr = reg_u32("UBR").map_or(String::new(), |u| format!(".{u}"));
    let release = reg_text("DisplayVersion").map_or(String::new(), |r| format!(" ({r})"));
    format!("build {build}{ubr}{release}")
}

fn reg_read(name: &str, flags: u32, buf: &mut [u16]) -> Option<usize> {
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_LOCAL_MACHINE};
    let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
    let (key, name) = (wide(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"), wide(name));
    let mut len = std::mem::size_of_val(buf) as u32;
    let r = unsafe { RegGetValueW(HKEY_LOCAL_MACHINE, key.as_ptr(), name.as_ptr(), flags, std::ptr::null_mut(), buf.as_mut_ptr() as _, &mut len) };
    (r == 0).then_some(len as usize / 2)
}

fn reg_text(name: &str) -> Option<String> {
    let mut buf = [0u16; 64];
    let n = reg_read(name, windows_sys::Win32::System::Registry::RRF_RT_REG_SZ, &mut buf)?;
    Some(String::from_utf16_lossy(&buf[..n]).trim_end_matches('\0').to_string()).filter(|s| !s.is_empty())
}

fn reg_u32(name: &str) -> Option<u32> {
    let mut buf = [0u16; 2];
    reg_read(name, windows_sys::Win32::System::Registry::RRF_RT_REG_DWORD, &mut buf)?;
    Some(buf[0] as u32 | (buf[1] as u32) << 16)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hid::Collection;
    use crate::protocol::{Battery, Firmware, DEFAULT_BUTTONS, DEFAULT_SETTINGS};

    const HEAD: &str = "Laporan Wispmouse 1.2.3\nWindows: x\nTanggal: y\n";

    fn device(vid: u16, pid: u16, name: &str, page: u16, usage: u16) -> SeenDevice {
        SeenDevice { vid, pid, name: name.into(), collections: vec![(Some(1), Collection { page, usage, in_len: 8, out_len: 0, feature_len: 0 })] }
    }

    fn connected() -> State {
        let caps = driver::logitech::superlight_caps().clone();
        State {
            connected: true,
            responding: true,
            mode: Some("Receiver".into()),
            firmware: Some(Firmware { name: "PRO X Wireless".into(), receiver: String::new(), mouse: String::new(), model: "PRO X Superlight".into(), max_dpi: 25600 }),
            battery: Some(Battery { percent: Some(70), charging: false, ..Battery::now() }),
            settings: Some(DEFAULT_SETTINGS),
            buttons: Some(DEFAULT_BUTTONS),
            stored: Some(driver::Stored { rev: 1, name: "RahasiaProfil".into(), enabled: vec![true, false], gshift: DEFAULT_BUTTONS }),
            caps: Some(caps),
            ..Default::default()
        }
    }

    /// Without a connect round.
    fn build(head: &str, st: &State, devices: &[SeenDevice], diagnose: Option<Result<String, String>>) -> String {
        super::build(head, st, devices, &None, diagnose)
    }

    fn tried(driver: &'static str, result: Tried, error: Option<&str>) -> crate::device::Try {
        crate::device::Try { driver, result, error: error.map(Into::into), at: std::time::Instant::now() }
    }

    #[test]
    fn a_model_the_mouse_did_not_tell_is_not_left_empty() {
        let mut st = connected();
        let f = st.firmware.as_mut().unwrap();
        (f.name, f.model, f.max_dpi) = (String::new(), String::new(), 0);
        let name = st.caps.as_ref().unwrap().name;
        let text = build("x", &st, &[], None);
        assert!(text.contains(&format!("Model: {name}, nama: {name}, firmware mouse: -, receiver: -, DPI maks: -")), "{text}");
    }

    #[test]
    fn tells_why_a_plugged_in_mouse_did_not_open() {
        let round = Some(vec![
            tried("a", Tried::Failed, Some(r"akses ditolak \\?\hid#vid_373b&pid_1293#SN12345678#{x}")),
            tried("b", Tried::Failed, None),
            tried("c", Tried::Absent, None),
            tried("d", Tried::Blocked("ATK HUB"), None),
            tried("e", Tried::NotAsked, None),
        ]);
        // nothing connected
        let t = scrub(&super::build(HEAD, &State::default(), &[], &round, None), &[]);
        for line in [
            "a: gagal dibuka: akses ditolak *** [0 detik lalu]",
            "b: gagal dibuka (driver tidak memberi alasan) [0",
            "c: tidak menemukan mouse-nya [0",
            "d: tidak dicoba, aplikasi resmi ATK HUB sedang terbuka [0",
            "e: tercolok tapi tidak dicoba, mouse lain sudah dibuka [0",
        ] {
            assert!(t.contains(line), "{line}: {t}");
        }
        assert!(!t.contains("SN12345678"));
        assert!(super::build(HEAD, &State::default(), &[], &Some(vec![]), None).contains("Tidak ada driver yang cocok"));
        assert!(build(HEAD, &State::default(), &[], None).contains("== Percobaan membuka ==\nBelum ada percobaan."));
        // a long round does not push the other parts out
        let long = Some((0..60).map(|_| tried("x", Tried::Failed, Some(&"e".repeat(900)))).collect());
        let many: Vec<_> = (0..400).map(|i| device(0x1234, i, "mouse", 1, 2)).collect();
        let t = super::build(HEAD, &connected(), &many, &long, Some(Ok("z".repeat(60_000))));
        assert!(t.chars().count() <= MAX && t.matches('z').count() > MAX_DIAGNOSE - 50, "{}", t.chars().count());
        assert!(t.contains("[dipotong] [0 detik lalu]\nx: gagal") && t.contains("\n== Perangkat HID") && t.contains("\n== Bacaan driver"));
    }

    #[test]
    fn works_without_a_mouse() {
        let t = build(HEAD, &State::default(), &[], None);
        assert!(t.starts_with("Laporan Wispmouse 1.2.3\n"), "{t}");
        for part in ["Terhubung: tidak", "Belum ada mouse", "Setting: tidak terbaca", "(tidak ada)", "Dilewati: tidak ada mouse"] {
            assert!(t.contains(part), "{part}: {t}");
        }
    }

    /// The real path with a worker that is gone: still a report, whatever is plugged in here.
    #[test]
    fn gather_always_gives_a_text() {
        let t = gather(&Handle::dead(State::default()), "9.9.9");
        assert!(t.starts_with("Laporan Wispmouse 9.9.9\nWindows: build ") && t.contains("Dilewati"), "{t}");
        let t = gather(&Handle::dead(connected()), "9.9.9");
        assert!(t.contains("GAGAL: worker berhenti") && t.contains("PRO X Superlight"), "{t}");
        assert!(!t.contains(r"\\?\") && t.chars().count() <= MAX);
    }

    #[test]
    fn says_what_the_app_shows_and_which_features_are_on() {
        let t = build(HEAD, &connected(), &[], Some(Err(NO_DIAGNOSE.into())));
        for part in ["Driver: logitech", "Baterai: 70%, mengisi: tidak, level dibaca 0 detik lalu, level lama: tidak", "\"dpi\":[", "Tombol: ", "tidak punya bacaan tambahan"] {
            assert!(t.contains(part), "{part}: {t}");
        }
        let line = |k: &str| t.lines().find(|l| l.starts_with(k)).unwrap().to_string();
        assert!(line("Fitur nyala").contains("buttons_on_save") && line("Fitur mati").contains("onboard_autoclick"));
        assert!(line("Nilai fitur").contains("extras=[") && line("Nilai fitur").contains("rates_hz=["));
    }

    #[test]
    fn a_failing_diagnose_keeps_the_rest() {
        let t = build(HEAD, &connected(), &[device(0x1234, 1, "Mouse X", 1, 2)], Some(Err("timeout menunggu device".into())));
        assert!(t.contains("GAGAL: timeout menunggu device") && t.contains("1234:0001") && t.contains("Baterai: 70%"), "{t}");
    }

    #[test]
    fn official_app_skips_the_drivers_reading() {
        let st = State { official_app: true, connected: false, ..connected() };
        let t = build(HEAD, &st, &[], None);
        assert!(t.contains("aplikasi resmi terbuka: ya") && t.contains("Dilewati: aplikasi resmi"), "{t}");
    }

    #[test]
    fn devices_say_whether_a_driver_knows_them() {
        let (v, p) = driver::logitech::superlight_caps().usb_ids[0];
        let list = [device(v, p, "Listed", 1, 2), device(0x1234, 1, "New mouse", 1, 2), device(0x1234, 2, "Keyboard", 1, 6)];
        let t = build(HEAD, &State::default(), &list, None);
        assert!(t.contains("ada di daftar driver (logitech"), "{t}");
        assert!(t.contains("New mouse") && t.contains("belum ada di daftar driver") && t.contains("page 0x0001 usage 0x0002"));
        assert!(!t.contains("Keyboard"), "{t}");
        let t = build(HEAD, &connected(), &list, None);
        assert!(t.contains("dipakai driver logitech"), "{t}");
    }

    #[test]
    fn nothing_private_goes_in() {
        let mut st = connected();
        st.error = Some(r"gagal: C:\Users\Budi Santoso\AppData\x.json dan \\?\hid#vid_046d&pid_c547&mi_02#7&abc123&0#{guid} (akses ditolak), budi01".into());
        let t = scrub(&build(HEAD, &st, &[device(0x1234, 1, "BUDI01 mouse", 1, 2)], None), &["Budi01".into(), "PC".into()]);
        for private in ["RahasiaProfil", "Budi", "BUDI01", "abc123", r"\\?\", "guid"] {
            assert!(!t.contains(private), "{private}: {t}");
        }
        assert!(t.contains(r"\Users\***\AppData") && t.contains("(akses ditolak)") && t.contains("*** mouse"), "{t}");
        // only whole words, and text with other letters stays whole
        assert_eq!(scrub("budi budiman é budi", &["Budi".into()]), "*** budiman é ***");
        assert_eq!(scrub("mouse é", &[String::new(), "é".into()]), "mouse é");
    }

    /// Every form a device path or a home folder can take in an error text.
    #[test]
    fn paths_and_serial_numbers_are_taken_out() {
        for path in [
            r"\\?\hid#vid_1532&pid_00b7#SN12345678#{4d1e55b2}",
            r"\\?\HID#VID_1532&PID_00B7&MI_00#SN12345678&0&0000#{4d1e55b2}\kbd",
            r"hid#vid_1532&pid_00b7#SN12345678#{4d1e55b2}",
            r"HID\VID_1532&PID_00B7\SN12345678",
            r"USB\VID_1532&PID_00B7\SN12345678",
            r"usb#vid_1532&pid_00b7#SN12345678",
        ] {
            let st = State { error: Some(format!("gagal membuka device: {path} (kode 5)")), ..connected() };
            for diagnose in [None, Some(Ok(path.to_string())), Some(Err(path.to_string()))] {
                let t = scrub(&build(HEAD, &st, &[], diagnose), &[]);
                assert!(!t.contains("SN12345678") && t.contains("gagal membuka device: *** (kode 5)"), "{path}: {t}");
            }
        }
        for home in [r"C:\Users\Siti Aminah\AppData\a.json", r"c:\users\Siti Aminah", "C:/Users/Siti Aminah/a", r"\\?\C:\Users\Siti\a"] {
            let t = scrub(&format!("tulis {home}\nlanjut"), &[]);
            assert!(!t.contains("Siti") && !t.contains("Aminah") && t.ends_with("\nlanjut"), "{home}: {t}");
        }
    }

    /// The devices plugged in here: the instance part of their paths (a serial number, for some) is not in the report,
    /// and nothing in the HID layer asks for the serial number.
    #[test]
    fn real_device_paths_stay_out() {
        let t = gather(&Handle::dead(connected()), "1").to_lowercase();
        for (v, p) in crate::hid::present_ids() {
            for (path, _) in crate::hid::collections(v, p) {
                let instance = path.split('#').nth(2).unwrap_or_default().to_lowercase();
                assert!(instance.len() < 6 || !t.contains(&instance), "{v:04X}:{p:04X}");
            }
        }
        assert!(!include_str!("hid.rs").contains("SerialNumber"));
    }

    #[test]
    fn stays_short_enough_for_a_chat() {
        let many: Vec<_> = (0..400).map(|i| device(0x1234, i, "é long product name of a mouse", 1, 2)).collect();
        let st = State { error: Some("e".repeat(9000)), ..connected() };
        let t = build(HEAD, &st, &many, Some(Ok("é".repeat(60_000))));
        assert!(t.chars().count() <= MAX, "{}", t.chars().count());
        assert!(t.contains("[dipotong]") && t.contains("== Bacaan driver ==\né"));
        let t = scrub(&"abc ".repeat(MAX / 4), &["abc".into()]);
        assert!(t.chars().count() <= MAX);
    }
}
