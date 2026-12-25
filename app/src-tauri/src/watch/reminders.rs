//! Reminders by the clock: charge tonight, take it off the charger, still low, the week's numbers.

use super::*;

/// Charging reminder: once a day, at the set time (within half an hour after it), when the battery is low.
pub fn start_reminder(app: AppHandle) {
    const BELOW: u8 = 30;
    let _ = std::thread::Builder::new().name("reminder".into()).spawn(move || {
        let mut fired_on = String::new();
        loop {
            std::thread::sleep(Duration::from_secs(60));
            let p = app.state::<Store>().get();
            critical_repeat(&app, &p);
            unplug_check(&app, &p);
            weekly_check(&app, &p);
            if !p.remind {
                continue;
            }
            let (day, min) = crate::winutil::local_now();
            if day == fired_on || min < p.remind_at || min >= p.remind_at + 30 {
                continue;
            }
            let st = app.state::<Handle>().snapshot();
            // a mouse that does not answer shows an old level: wait until it does
            let Some(b) = st.battery.as_ref().filter(|_| st.connected && st.responding) else { continue };
            fired_on = day;
            if let (false, Some(pct)) = (st.charging(), b.percent) {
                if pct < BELOW {
                    osd::show(Msg::new(Kind::Warn, format!("{} · {}", t("Jangan lupa ngecas"), t("taruh di dock malam ini")), format!("{pct}%")).meter(Meter::Battery(pct)));
                }
            }
        }
    });
}

/// "Last week · 3.24 km" / "45,210 clicks": the Monday summary (shown once per week, from 09:00, or later in the
/// week if the PC was off on Monday). Numbers follow the language.
pub fn weekly_msg(clicks: u32, meters: f64) -> Msg {
    let en = crate::i18n::is_en();
    let group = |n: u32| {
        let s = n.to_string();
        let mut out = String::new();
        for (i, c) in s.chars().enumerate() {
            if i > 0 && (s.len() - i) % 3 == 0 {
                out.push(if en { ',' } else { '.' });
            }
            out.push(c);
        }
        out
    };
    let dist = if meters >= 1000.0 {
        let km = format!("{:.2}", meters / 1000.0);
        format!("{} km", if en { km } else { km.replace('.', ",") })
    } else {
        format!("{} m", meters.round() as u32)
    };
    Msg::new(Kind::Info, format!("{} · {dist}", t("Minggu lalu")), format!("{} {}", group(clicks), t("klik")))
}

pub(super) fn weekly_check(app: &AppHandle, p: &crate::prefs::Prefs) {
    if !p.weekly {
        return;
    }
    let (today, min) = crate::winutil::local_now();
    let Some(day) = crate::stats::day_number(&today) else { return };
    let weekday = (day + 3).rem_euclid(7); // 0 = Monday (1970-01-01 was a Thursday)
    let monday = crate::stats::date_of(day - weekday);
    if p.weekly_shown == monday || (weekday == 0 && min < 9 * 60) {
        return;
    }
    // last week: the 7 days before this Monday
    let from = crate::stats::date_of(day - weekday - 7);
    let days = app.state::<std::sync::Arc<crate::stats::Stats>>().days();
    let week: Vec<_> = days.iter().filter(|d| d.date >= from && d.date < monday).collect();
    let clicks: u32 = week.iter().map(|d| d.left + d.right + d.middle + d.side).sum();
    let meters: f64 = week.iter().map(|d| d.meters).sum();
    app.state::<Store>().update(|p| p.weekly_shown = monday.clone());
    if clicks > 0 {
        osd::show(weekly_msg(clicks, meters));
    }
}

/// Battery care: since when the mouse sits on the dock at 100 %, and whether that was already mentioned.
pub(super) static FULL_SINCE: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

pub(super) static UNPLUG_SAID: AtomicBool = AtomicBool::new(false);

/// "Still on the dock, take it off to spare the battery" after it sat at 100 % for the chosen hours.
pub fn unplug_msg(hours: u8) -> Msg {
    Msg::new(Kind::Full, format!("{} · {}", t("Masih di dock"), t("angkat supaya baterai awet")), format!("100% · {hours} {}", t("jam")))
        .meter(Meter::Battery(100))
}

/// Checked once a minute. Relies on the charging flag the mouse reports (the dock itself is invisible to Windows).
pub(super) fn unplug_check(app: &AppHandle, p: &crate::prefs::Prefs) {
    let st = app.state::<Handle>().snapshot();
    let full_on_dock = st.connected && st.charging() && st.battery.as_ref().is_some_and(|b| b.percent == Some(100));
    let mut since = FULL_SINCE.lock().unwrap();
    if !full_on_dock {
        *since = None;
        UNPLUG_SAID.store(false, Ordering::Relaxed); // lifted off: the next full charge may remind again
        return;
    }
    let start = *since.get_or_insert_with(Instant::now);
    if p.unplug_remind && !UNPLUG_SAID.load(Ordering::Relaxed) && start.elapsed() >= Duration::from_secs(p.unplug_after_h as u64 * 3600) {
        UNPLUG_SAID.store(true, Ordering::Relaxed); // once per charge
        drop(since);
        osd::show(unplug_msg(p.unplug_after_h));
    }
}

/// Still at or below the lowest low-battery threshold and not charging: warn again every `crit_repeat` minutes.
pub(super) fn critical_repeat(app: &AppHandle, p: &crate::prefs::Prefs) {
    if !p.notify_low || p.crit_repeat == 0 {
        return;
    }
    let st = app.state::<Handle>().snapshot();
    let (Some(b), true) = (st.battery.as_ref(), st.connected && st.responding) else { return };
    let crit = p.low_at.iter().copied().filter(|&th| th > 0).min().unwrap_or(0);
    let Some(pct) = b.percent.filter(|&pct| !st.charging() && pct <= crit) else { return };
    let mut last = LAST_LOW.lock().unwrap();
    if last.is_some_and(|t| t.elapsed() < Duration::from_secs(p.crit_repeat as u64 * 60)) {
        return;
    }
    *last = Some(Instant::now());
    drop(last);
    osd::show(low_msg(pct));
}
