fn look(bg: &str, light: bool) -> OsdLook {
    let c = |v: &str| v.to_string();
    OsdLook { bg: c(bg), edge: c("#e5e5e0"), dim: c("#d4d4cf"), muted: c("#6b6b66"), text: c("#1c1c1a"), accent: c("#65a30d"), red: c("#dc2626"), cyan: c("#0284c7"), amber: c("#d97706"), light }
}

/// The window's theme colours reach the popup, a bad colour is refused, and no look means the built-in one.
#[test]
fn popup_takes_the_window_look() {
    assert_eq!(hex("#ffffff"), Some(rgb(255, 255, 255)));
    assert_eq!(hex("#65a30d"), Some(rgb(0x65, 0xa3, 0x0d)));
    assert!(hex("65a30d").is_none() && hex("#65a30").is_none() && hex("#65a30z").is_none() && hex("#é5a30d").is_none());
    assert!(check_look(&look("#ffffff", true)).is_ok());
    assert!(check_look(&look("white", true)).unwrap_err().contains("bg"));
    set_look(Some(&look("#ffffff", true)));
    let p = pal();
    assert_eq!((p.bg, p.accent, p.flash), (rgb(255, 255, 255), rgb(0x65, 0xa3, 0x0d), rgb(0x1c, 0x1c, 0x1a)));
    set_look(Some(&look("#101010", false)));
    assert_eq!(pal().flash, rgb(255, 255, 255));
    set_look(None);
    assert_eq!(pal().bg, built_in(windows_light()).bg);
    let (l, d) = (built_in(true), built_in(false));
    assert_eq!((l.bg, l.accent, l.flash), (rgb(0xf4, 0xf8, 0xfb), rgb(0x1f, 0x4e, 0x7d), l.text));
    assert_eq!((d.bg, d.accent, d.flash), (rgb(0x1a, 0x1d, 0x22), rgb(0x7c, 0xc0, 0xff), WHITE));
}

use super::*;

/// Shows every popup kind on the real screen (with sounds), without the app or the mouse:
/// `cargo test demo_popups -- --ignored --nocapture`
#[test]
#[ignore]
fn demo_popups() {
    start();
    std::thread::sleep(std::time::Duration::from_millis(400));
    let pause = |ms| std::thread::sleep(std::time::Duration::from_millis(ms));
    let demo = [
        (Msg::new(Kind::Link(true), "Mouse terhubung", "2.4 GHz"), 2600),
        (Msg::new(Kind::Dpi, "Stage 3", "1600 DPI").meter(Meter::Stages(3, 6)), 1200),
        (Msg::new(Kind::Dpi, "Stage 4", "3200 DPI").meter(Meter::Stages(4, 6)), 1200),
        (Msg::new(Kind::Dpi, "Stage 2", "800 DPI").meter(Meter::Stages(2, 6)), 2400),
        (Msg::new(Kind::Charge, "Mengisi daya", "84%").meter(Meter::Battery(84)), 3400),
        (Msg::new(Kind::Uncharge, "Berhenti mengisi", "84%").meter(Meter::Battery(84)), 2800),
        (Msg::new(Kind::Full, "Baterai penuh · kabel boleh dicabut", "100%").meter(Meter::Battery(100)), 4000),
        (Msg::new(Kind::Warn, "Baterai lemah · segera isi daya", "20%").meter(Meter::Battery(20)), 4000),
        (Msg::new(Kind::Info, "Polling rate", "500 Hz"), 2400),
        (Msg::new(Kind::Link(false), "Mouse terputus", "dongle atau kabel dicabut"), 3000),
    ];
    for (m, ms) in demo {
        show(m);
        pause(ms);
    }
    pause(800);
}

/// Shows each popup style on the real screen and lets a script photograph it (see the session notes):
/// `OSD_SHOTDIR=<dir> cargo test demo_styles -- --ignored`
#[test]
#[ignore]
fn demo_styles() {
    let dir = std::path::PathBuf::from(std::env::var("OSD_SHOTDIR").expect("OSD_SHOTDIR"));
    set_detail_source(|m| match m.kind {
        Kind::Dpi => Some(format!("Stage 3/6 · 1000 Hz · ±{} cm = 1 screen width", cm_across(1600, screen_width(), false))),
        Kind::Warn => Some("± 3 h left".into()),
        _ => None,
    });
    start();
    std::thread::sleep(std::time::Duration::from_millis(400));
    let shots = [
        ("mini", 96, Msg::new(Kind::Dpi, "Stage 3", "1600 DPI").meter(Meter::Stages(3, 6))),
        ("normal", 96, Msg::new(Kind::Dpi, "Stage 3", "1600 DPI").meter(Meter::Stages(3, 6))),
        ("large", 96, Msg::new(Kind::Dpi, "Stage 3", "1600 DPI").meter(Meter::Stages(3, 6))),
        ("detail", 96, Msg::new(Kind::Dpi, "Stage 3", "1600 DPI").meter(Meter::Stages(3, 6))),
        ("detail", 96, Msg::new(Kind::Warn, "Low battery · charge soon", "20%").meter(Meter::Battery(20))),
        ("mini", 96, Msg::new(Kind::Warn, "Low battery · charge soon", "20%").meter(Meter::Battery(20))),
        ("normal", 55, Msg::new(Kind::Dpi, "Stage 3", "1600 DPI").meter(Meter::Stages(3, 6))),
    ];
    for (i, (style, op, m)) in shots.into_iter().enumerate() {
        configure("bottom", "long", style, op);
        show(m);
        std::thread::sleep(std::time::Duration::from_millis(900));
        let a = ANIM.lock().unwrap();
        std::fs::write(dir.join(format!("{i}.ready")), format!("{} {} {} {}", a.x, a.y, a.w, a.h)).unwrap();
        drop(a);
        for _ in 0..100 {
            if dir.join(format!("{i}.done")).exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

/// Shows the popup at each of the six spots and lets a script note where it landed:
/// `OSD_SHOTDIR=<dir> cargo test demo_positions -- --ignored`
#[test]
#[ignore]
fn demo_positions() {
    let dir = std::path::PathBuf::from(std::env::var("OSD_SHOTDIR").expect("OSD_SHOTDIR"));
    start();
    std::thread::sleep(std::time::Duration::from_millis(400));
    for (i, pos) in POSITIONS.iter().enumerate() {
        configure(pos, "long", "normal", 96);
        show(Msg::new(Kind::Dpi, *pos, "1600 DPI").meter(Meter::Stages(3, 6)));
        std::thread::sleep(std::time::Duration::from_millis(900));
        let a = ANIM.lock().unwrap();
        std::fs::write(dir.join(format!("{i}.ready")), format!("{} {} {} {}", a.x, a.y, a.w, a.h)).unwrap();
        drop(a);
        for _ in 0..100 {
            if dir.join(format!("{i}.done")).exists() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
    }
}

#[test]
fn cm_across_the_screen() {
    assert_eq!(cm_across(1600, 1920, false), "3");
    assert_eq!(cm_across(3200, 1920, true), "1,5");
    assert_eq!(cm_across(800, 1920, false), "6.1");
    assert_eq!(cm_across(400, 1920, false), "12");
}

#[test]
fn reads_dpi_back() {
    assert_eq!(dpi_of("1600 DPI"), Some(1600));
    assert_eq!(dpi_of("500 Hz"), None);
}

#[test]
fn easing_ends_where_it_should() {
    for f in [ease_out, ease_in, ease_back] {
        assert!(f(0.0).abs() < 1e-4 && (f(1.0) - 1.0).abs() < 1e-4);
    }
}
