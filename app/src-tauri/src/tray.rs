//! Tray icon: battery % (or DPI stage, or a bolt while charging) drawn into the icon, status tooltip,
//! quick-toggle menu.

use std::sync::Mutex;

use tauri::image::Image;
use tauri::menu::{CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager};
use tauri_plugin_autostart::ManagerExt;

use crate::device::{Cmd, Handle, State};
use crate::history::History;
use crate::i18n::t;
use crate::prefs::{Store, TrayShows};

const TRAY_ID: &str = "main";
const BASE_ICON: &[u8] = include_bytes!("../icons/32x32.png");

/// What the current menu was built from. The menu is only rebuilt when this changes: replacing the menu
/// while it is open would swallow the click (that is how "Keluar" could get lost).
static MENU_KEY: Mutex<String> = Mutex::new(String::new());

pub fn build(app: &AppHandle) -> tauri::Result<()> {
    TrayIconBuilder::with_id(TRAY_ID)
        .icon(Image::from_bytes(BASE_ICON)?)
        .tooltip("Wispmouse")
        .menu(&menu(app, &State::default())?)
        .show_menu_on_left_click(false)
        .on_menu_event(on_menu)
        .on_tray_icon_event(|tray, e| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e {
                crate::open_settings(tray.app_handle());
            }
        })
        .build(app)?;
    if !cfg!(debug_assertions) {
        std::thread::spawn(|| {
            // Windows lists the icon a moment after it shows up, later while the PC is still starting
            for _ in 0..60 {
                if crate::winutil::show_on_taskbar() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_secs(1));
            }
        });
    }
    Ok(())
}

pub fn refresh(app: &AppHandle, st: &State) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else { return };
    let prefs = app.state::<Store>().get();
    let _ = tray.set_tooltip(Some(tooltip(app, st)));
    let _ = tray.set_icon(Some(icon(st, prefs.tray_shows, prefs.low_at[0])));

    let key = format!(
        "{}|{}|{}|{:?}|{:?}|{:?}|{:?}|{:?}|{:?}|{}",
        crate::i18n::is_en(),
        status_line(st),
        battery_text(app, st),
        st.settings,
        st.limits,
        prefs.tray_shows,
        prefs.presets.iter().map(|p| &p.name).collect::<Vec<_>>(),
        preset_fits(&prefs.presets, st),
        st.responding,
        app.autolaunch().is_enabled().unwrap_or(false)
    ) + &format!("|{:?}", crate::update::ready_version());
    let mut last = MENU_KEY.lock().unwrap();
    if *last != key {
        if let Ok(m) = menu(app, st) {
            let _ = tray.set_menu(Some(m));
            *last = key;
        }
    }
}

fn on_menu(app: &AppHandle, e: MenuEvent) {
    let id = e.id().as_ref();
    let dev = app.state::<Handle>();
    if let Some(n) = id.strip_prefix("stage:").and_then(|n| n.parse().ok()) {
        dev.send(Cmd::SetStage(n));
    } else if let Some(n) = id.strip_prefix("rate:").and_then(|n| n.parse().ok()) {
        dev.send(Cmd::SetRate(n, None));
    } else if let Some(i) = id.strip_prefix("preset:").and_then(|n| n.parse::<usize>().ok()) {
        if let Some(p) = app.state::<Store>().get().presets.get(i).cloned() {
            let app = app.clone();
            std::thread::spawn(move || {
                let _ = crate::watch::apply_preset(&app, &p);
            });
        }
    } else {
        match id {
            "open" => crate::open_settings(app),
            "show:battery" | "show:stage" => {
                let v = if id == "show:stage" { TrayShows::Stage } else { TrayShows::Battery };
                app.state::<Store>().update(|p| p.tray_shows = v);
                refresh(app, &dev.snapshot());
            }
            "autostart" => {
                let al = app.autolaunch();
                let _ = if al.is_enabled().unwrap_or(false) { al.disable() } else { al.enable() };
                refresh(app, &dev.snapshot());
            }
            "update" => {
                let _ = crate::update::install(app);
            }
            "quit" => app.exit(0),
            _ => {}
        }
    }
}

/// Longest error shown in the tray (menu header and tooltip, which Windows cuts at 127 characters).
const ERROR_CHARS: usize = 70;

fn status_line(st: &State) -> String {
    if st.official_app {
        return t(st.caps.as_ref().map(|c| c.official_msg).unwrap_or("App SPIRIT resmi sedang terbuka")).into();
    }
    // the driver's reason (a mouse it sees but cannot use, a write that failed) instead of a silent state
    let err = st.error.as_deref().map(|e| {
        let e = crate::i18n::message(e.trim()).unwrap_or_else(|| t("Ada masalah, buka Wispmouse").into());
        if e.chars().count() > ERROR_CHARS { format!("{}…", e.chars().take(ERROR_CHARS - 1).collect::<String>()) } else { e }
    });
    if !st.connected {
        return err.unwrap_or_else(|| t("Mouse tidak terhubung").into());
    }
    let model = st.model_name();
    if let Some(e) = err {
        return format!("{model} · {e}");
    }
    let mode = t_mode(st.mode.as_deref().unwrap_or(""));
    if !st.responding && st.caps.as_ref().is_none_or(|c| c.settings) {
        return format!("{model} · {}", t("Nyalakan mouse-mu"));
    }
    format!("{model} · {mode}")
}

/// Which presets can go to this mouse now: settings it can write and read, and the window's fit check.
fn preset_fits(presets: &[crate::prefs::Preset], st: &State) -> Vec<bool> {
    let can = st.caps.as_ref().is_some_and(|c| c.settings) && st.settings.is_some();
    presets
        .iter()
        .map(|p| {
            let (mut s, mut b) = (p.settings.clone(), p.buttons);
            can && crate::watch::fit_to_mouse(&p.driver, p.stored_hz(), p.own_buttons, st, &mut s, &mut b, &mut p.light.clone()).is_ok()
        })
        .collect()
}

/// Connection mode as shown ("2.4 GHz" stays, the cable gets translated).
fn t_mode(m: &str) -> &str {
    if m == "Kabel USB" { t("Kabel USB") } else { m }
}

pub fn hours_text(h: f64) -> String {
    if h >= 48.0 {
        format!("± {} {}", (h / 24.0).round(), t("hari"))
    } else if h >= 1.0 {
        format!("± {} {}", h.round(), t("jam"))
    } else {
        t("< 1 jam").into()
    }
}

fn battery_text(app: &AppHandle, st: &State) -> String {
    let Some(b) = st.battery.as_ref() else { return format!("{} –", t("Baterai")) };
    if st.charging() {
        return match b.percent {
            Some(p) => format!("⚡ {} · {p}%", t("Mengisi daya")),
            None => format!("⚡ {}", t("Mengisi daya")),
        };
    }
    match (b.percent, app.state::<History>().estimate_hours()) {
        (Some(p), Some(h)) => format!("{} {p}% · {} {}", t("Baterai"), hours_text(h), t("lagi")),
        (Some(p), None) => format!("{} {p}%", t("Baterai")),
        (None, _) => format!("{} ?", t("Baterai")),
    }
}

/// Today's clicks and distance for the tray tooltip (only when counting is on and something was counted).
fn today_text(app: &AppHandle) -> Option<String> {
    if !app.state::<Store>().get().stats {
        return None;
    }
    let today = crate::winutil::local_now().0;
    let days = app.state::<std::sync::Arc<crate::stats::Stats>>().days();
    let d = days.last().filter(|d| d.date == today)?;
    let clicks = d.left + d.right + d.middle + d.side;
    let dist = if d.meters >= 1000.0 { format!("{:.1} km", d.meters / 1000.0) } else { format!("{} m", d.meters.round() as u32) };
    (clicks > 0).then(|| format!("{}: {clicks} {} · {dist}", t("Hari ini"), t("klik")))
}

fn t_calc() -> &'static str {
    t("Menghitung perkiraan…")
}

fn t_lower(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().chain(c).collect()).unwrap_or_default()
}

fn tooltip(app: &AppHandle, st: &State) -> String {
    let mut t = status_line(st);
    if st.connected && st.battery.is_some() {
        t += &format!("\n{}", battery_text(app, st));
        let b = st.battery.as_ref().unwrap();
        if !st.charging() && b.percent.is_some() && app.state::<History>().estimate_hours().is_none() {
            t += &format!(" · {}", t_lower(t_calc()));
        }
    }
    if let (true, Some(s)) = (st.connected, st.settings.as_ref()) {
        // active_stage 0: the mouse is on a stage the app cannot show (e.g. stage 7 of 8)
        if s.active_stage >= 1 {
            let i = State::stage_index(s);
            // dpi 0: a stored DPI the app cannot show (kept as is)
            match s.dpi[i] {
                0 => t += &format!("\nStage {} · ? DPI", s.active_stage),
                d => t += &format!("\nStage {} · {d} DPI", s.active_stage),
            }
        } else {
            t += "\nStage ?";
        }
        if let Some(hz) = st.rate_hz() {
            t += &format!(" · {hz} Hz");
        }
    }
    if let Some(today) = today_text(app) {
        t += &format!("\n{today}");
    }
    t.chars().take(127).collect()
}

fn menu(app: &AppHandle, st: &State) -> tauri::Result<Menu<tauri::Wry>> {
    let live = st.connected && st.responding && !st.official_app;
    let header = MenuItem::with_id(app, "hdr", status_line(st), false, None::<&str>)?;
    let battery = MenuItem::with_id(app, "bat", battery_text(app, st), false, None::<&str>)?;

    let mut stage_items = Vec::new();
    let mut rate_items = Vec::new();
    if let Some(s) = st.settings.as_ref() {
        for i in 1..=s.dpi_count.min(s.dpi.len() as u8) {
            let label = match s.dpi[i as usize - 1] {
                0 => format!("{i}  ·  ? DPI"),
                d => format!("{i}  ·  {d} DPI"),
            };
            stage_items.push(CheckMenuItem::with_id(app, format!("stage:{i}"), label, live, s.active_stage == i, None::<&str>)?);
        }
        for (i, hz) in st.rates().iter().enumerate() {
            let idx = i as u8 + 1;
            // a rate this connection does not take (cable at a fixed rate, model limits) is shown but not offered
            rate_items.push(CheckMenuItem::with_id(app, format!("rate:{idx}"), format!("{hz} Hz"), live && st.rate_live() && st.rate_ok(*hz), s.rate_idx == idx, None::<&str>)?);
        }
    }
    let prefs = app.state::<Store>().get();
    let mut preset_items = Vec::new();
    for ((i, p), fits) in prefs.presets.iter().enumerate().zip(preset_fits(&prefs.presets, st)) {
        preset_items.push(MenuItem::with_id(app, format!("preset:{i}"), &p.name, live && fits, None::<&str>)?);
    }
    fn as_dyn<T: IsMenuItem<tauri::Wry>>(v: &[T]) -> Vec<&dyn IsMenuItem<tauri::Wry>> {
        v.iter().map(|x| x as &dyn IsMenuItem<tauri::Wry>).collect()
    }
    let stages = Submenu::with_id_and_items(app, "stages", t("Stage DPI"), live && !stage_items.is_empty(), &as_dyn(&stage_items))?;
    let rates = Submenu::with_id_and_items(app, "rates", "Polling rate", live && !rate_items.is_empty(), &as_dyn(&rate_items))?;
    // a detected-only mouse, or one whose settings are not read yet, takes no preset
    let can_set = st.caps.as_ref().is_some_and(|c| c.settings) && st.settings.is_some();
    let presets = Submenu::with_id_and_items(app, "presets", t("Preset"), live && can_set && !preset_items.is_empty(), &as_dyn(&preset_items))?;

    let show_bat = CheckMenuItem::with_id(app, "show:battery", t("Baterai"), true, prefs.tray_shows == TrayShows::Battery, None::<&str>)?;
    let show_stage = CheckMenuItem::with_id(app, "show:stage", t("Stage DPI"), true, prefs.tray_shows == TrayShows::Stage, None::<&str>)?;
    let show = Submenu::with_id_and_items(app, "show", t("Angka di ikon tray"), true, &[&show_bat, &show_stage])?;
    let autostart = CheckMenuItem::with_id(
        app, "autostart", t("Jalankan saat Windows mulai"), true, app.autolaunch().is_enabled().unwrap_or(false), None::<&str>,
    )?;
    let open = MenuItem::with_id(app, "open", t("Buka pengaturan…"), true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", t("Keluar"), true, None::<&str>)?;
    let (sep, sep2, sep3) = (PredefinedMenuItem::separator(app)?, PredefinedMenuItem::separator(app)?, PredefinedMenuItem::separator(app)?);

    let mut items: Vec<&dyn IsMenuItem<tauri::Wry>> =
        vec![&header, &battery, &sep, &presets, &stages, &rates, &sep2, &open, &show, &autostart, &sep3];
    let update = match crate::update::ready_version() {
        Some(v) => Some(MenuItem::with_id(app, "update", format!("{} (v{v})", t("Restart & update")), true, None::<&str>)?),
        None => None,
    };
    if let Some(u) = &update {
        items.push(u);
    }
    items.push(&quit);
    Menu::with_items(app, &items)
}

// ---------------------------------------------------------------- icon drawing

const N: usize = 32;
const FONT: [[u8; 5]; 10] = [
    [7, 5, 5, 5, 7], [2, 6, 2, 2, 7], [7, 1, 7, 4, 7], [7, 1, 7, 1, 7], [5, 5, 7, 1, 1],
    [7, 4, 7, 1, 7], [7, 4, 7, 5, 7], [7, 1, 1, 1, 1], [7, 5, 7, 5, 7], [7, 5, 7, 1, 7],
];
const BG: [u8; 4] = [28, 30, 33, 255];
const WHITE: [u8; 4] = [236, 236, 230, 255];
const LIME: [u8; 4] = [190, 242, 100, 255];
const AMBER: [u8; 4] = [251, 191, 36, 255];
const RED: [u8; 4] = [248, 113, 113, 255];
const CYAN: [u8; 4] = [125, 211, 252, 255];
const GREY: [u8; 4] = [130, 132, 136, 255];
/// Lightning bolt outline on the 32 x 32 grid.
const BOLT: [(f32, f32); 6] = [(19.0, 3.0), (8.0, 18.0), (15.0, 18.0), (12.5, 29.0), (24.0, 13.0), (17.0, 13.0)];

/// Colour of the battery number: red at the low-battery level from Settings, amber at twice that, else white.
fn battery_color(p: u8, low: u8) -> [u8; 4] {
    let low = low.clamp(5, 50);
    if p <= low { RED } else if p <= (low * 2).min(60) { AMBER } else { WHITE }
}

fn icon(st: &State, shows: TrayShows, low: u8) -> Image<'static> {
    let base = || Image::from_bytes(BASE_ICON).map(|i| i.to_owned()).unwrap_or_else(|_| Image::new_owned(vec![0; N * N * 4], N as u32, N as u32));
    if !st.connected || st.official_app {
        return base();
    }
    let charging = st.charging();
    let pct = st.battery.as_ref().and_then(|b| b.percent);
    if charging && shows == TrayShows::Battery {
        // level known (read through the dongle): cyan number; only the cable: bolt. Grey while the mouse does not
        // answer: an old reading
        let c = if st.responding { CYAN } else { GREY };
        return match pct {
            Some(p) => Image::new_owned(draw_number(p as u32, c), N as u32, N as u32),
            None => Image::new_owned(draw_bolt(c), N as u32, N as u32),
        };
    }
    let (value, color) = match shows {
        TrayShows::Stage => match st.settings.as_ref() {
            Some(s) if s.active_stage >= 1 => (s.active_stage as u32, LIME),
            Some(_) => return base(),
            None => return base(),
        },
        TrayShows::Battery => match pct {
            Some(p) => (p as u32, battery_color(p, low)),
            None => return base(),
        },
    };
    let color = if st.responding { color } else { GREY };
    let mut px = draw_number(value, color);
    // showing the stage: a small dot in the corner still tells about the battery (charging / low)
    if shows == TrayShows::Stage && st.responding {
        let dot = if charging { Some(CYAN) } else { pct.filter(|&p| p <= low.clamp(5, 50)).map(|_| RED) };
        if let Some(c) = dot {
            draw_dot(&mut px, c);
        }
    }
    Image::new_owned(px, N as u32, N as u32)
}

fn background() -> Vec<u8> {
    let mut px = vec![0u8; N * N * 4];
    let r = 6i32;
    for y in 0..N as i32 {
        for x in 0..N as i32 {
            let cx = x.clamp(r, N as i32 - 1 - r);
            let cy = y.clamp(r, N as i32 - 1 - r);
            if (x - cx).pow(2) + (y - cy).pow(2) <= r * r {
                let i = (y as usize * N + x as usize) * 4;
                px[i..i + 4].copy_from_slice(&BG);
            }
        }
    }
    px
}

/// Status dot in the bottom-right corner, with a dark ring so it reads on top of the number.
fn draw_dot(px: &mut [u8], c: [u8; 4]) {
    let (cx, cy) = (26.0f32, 26.0f32);
    for y in 18..N {
        for x in 18..N {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            let i = (y * N + x) * 4;
            if d <= 3.6 {
                px[i..i + 4].copy_from_slice(&c);
            } else if d <= 5.4 {
                px[i..i + 4].copy_from_slice(&BG);
            }
        }
    }
}

fn draw_bolt(color: [u8; 4]) -> Vec<u8> {
    let mut px = background();
    for y in 0..N {
        for x in 0..N {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            // even-odd point-in-polygon
            let mut inside = false;
            let mut j = BOLT.len() - 1;
            for i in 0..BOLT.len() {
                let ((xi, yi), (xj, yj)) = (BOLT[i], BOLT[j]);
                if (yi > fy) != (yj > fy) && fx < (xj - xi) * (fy - yi) / (yj - yi) + xi {
                    inside = !inside;
                }
                j = i;
            }
            if inside {
                let i = (y * N + x) * 4;
                px[i..i + 4].copy_from_slice(&color);
            }
        }
    }
    px
}

fn draw_number(value: u32, color: [u8; 4]) -> Vec<u8> {
    let mut px = background();
    let mut put = |x: usize, y: usize| {
        if x < N && y < N {
            px[(y * N + x) * 4..(y * N + x) * 4 + 4].copy_from_slice(&color);
        }
    };
    let digits: Vec<usize> = value.to_string().bytes().map(|b| (b - b'0') as usize).collect();
    let (scale, gap) = if digits.len() >= 3 { (3, 1) } else { (4, 2) };
    let w = digits.len() * 3 * scale + (digits.len() - 1) * gap;
    let (x0, y0) = ((N - w) / 2, (N - 5 * scale) / 2);
    for (k, d) in digits.iter().enumerate() {
        let dx = x0 + k * (3 * scale + gap);
        for (row, bits) in FONT[*d].iter().enumerate() {
            for col in 0..3 {
                if bits & (4 >> col) != 0 {
                    for sy in 0..scale {
                        for sx in 0..scale {
                            put(dx + col * scale + sx, y0 + row * scale + sy);
                        }
                    }
                }
            }
        }
    }
    px
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn battery_colour_follows_the_low_level() {
        assert_eq!(battery_color(20, 20), RED);
        assert_eq!(battery_color(25, 30), RED); // own level 30 %
        assert_eq!(battery_color(35, 20), AMBER);
        assert_eq!(battery_color(80, 20), WHITE);
    }

    fn mouse() -> State {
        State {
            connected: true,
            responding: true,
            battery: Some(crate::protocol::Battery { percent: Some(55), charging: false, ..crate::protocol::Battery::now() }),
            settings: Some(crate::protocol::DEFAULT_SETTINGS),
            buttons: Some(crate::protocol::DEFAULT_BUTTONS),
            caps: Some(crate::driver::spirit::CAPS.clone()),
            ..Default::default()
        }
    }

    #[test]
    fn status_line_shows_the_error() {
        let _alone = crate::i18n::LANG_IN_TESTS.lock();
        crate::i18n::set("en");
        let gone = State { connected: false, error: Some("koneksi terputus: membaca device gagal (kode 1167)".into()), ..Default::default() };
        assert_eq!(status_line(&gone), "connection lost: reading the device failed (code 1167)");
        let odd = State { connected: false, error: Some("pesan yang tidak ada di daftar".into()), ..Default::default() };
        assert_eq!(status_line(&odd), "Something is wrong, open Wispmouse");
        crate::i18n::set("id");
        let st = State { connected: false, error: Some("Receiver Dell ditemukan, tapi mouse tidak terbaca".into()), ..Default::default() };
        assert_eq!(status_line(&st), "Receiver Dell ditemukan, tapi mouse tidak terbaca");
        let st = State { error: Some("debounce maksimal 20 ms".into()), ..mouse() };
        assert!(status_line(&st).ends_with(" · debounce maksimal 20 ms"));
        // long reasons are cut so the tooltip keeps its other lines
        let st = State { connected: false, error: Some("x".repeat(300)), ..Default::default() };
        assert_eq!(status_line(&st).chars().count(), ERROR_CHARS);
        assert!(!status_line(&mouse()).contains("debounce"));
    }

    #[test]
    fn presets_only_for_a_mouse_that_takes_them() {
        let p = |driver: &str, s: crate::protocol::Settings| crate::prefs::Preset { name: "p".into(), settings: s, buttons: crate::protocol::DEFAULT_BUTTONS, driver: driver.into(), light: None, own_buttons: true, rate_hz: None, own_rate: true };
        let ok = p("spirit", crate::protocol::DEFAULT_SETTINGS);
        let three = p("spirit", crate::protocol::Settings { dpi_count: 3, ..crate::protocol::DEFAULT_SETTINGS });
        assert_eq!(preset_fits(&[ok.clone(), three], &mouse()), vec![true, false]);
        // detected-only mouse, or settings not read yet
        let detected = State { caps: Some(crate::driver::Caps { settings: false, ..crate::driver::spirit::CAPS.clone() }), ..mouse() };
        assert_eq!(preset_fits(&[ok.clone()], &detected), vec![false]);
        assert_eq!(preset_fits(&[ok], &State { settings: None, ..mouse() }), vec![false]);
    }

    #[test]
    fn charging_icon_grey_when_not_answering() {
        let has = |img: &Image, c: [u8; 4]| img.rgba().chunks(4).any(|px| px == c);
        let charging = State { cable: true, ..mouse() }; // the cable counts as charging
        let on = icon(&charging, TrayShows::Battery, 20);
        assert!(has(&on, CYAN) && !has(&on, GREY));
        let asleep = icon(&State { responding: false, ..charging.clone() }, TrayShows::Battery, 20);
        assert!(has(&asleep, GREY) && !has(&asleep, CYAN));
        let mut no_level = State { responding: false, ..charging };
        no_level.battery = Some(crate::protocol::Battery { percent: None, charging: true, ..crate::protocol::Battery::now() });
        let bolt = icon(&no_level, TrayShows::Battery, 20);
        assert!(has(&bolt, GREY) && !has(&bolt, CYAN));
    }
}
