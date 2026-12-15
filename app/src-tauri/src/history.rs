//! Battery history (battery.json in the config dir) and a remaining-time estimate.

use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};


const KEEP_SECS: u64 = 30 * 24 * 3600;
const MAX_SAMPLES: usize = 5000;
/// A sample is stored on every change, and at least this often while the app runs ("still alive" marker).
const HEARTBEAT_SECS: u64 = 10 * 60;
/// Gaps longer than this (PC off, app closed) do not count as usage time.
const MAX_GAP_SECS: u64 = 15 * 60;
/// Until the current discharge run has enough data, the estimate uses the drain rate seen over this period
/// (earlier runs included), so unplugging after a charge doesn't start from "calculating" again.
const LEARN_SECS: u64 = 7 * 24 * 3600;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Sample {
    /// unix seconds
    pub t: u64,
    /// percent, absent while charging over the cable
    pub p: Option<u8>,
    /// charging
    pub c: bool,
    /// Caps id of the mouse it was read from. "" = written before this was stored: counts as any mouse.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub d: String,
}

impl Sample {
    /// Both readings can be from the same mouse (another mouse's level is not a drain or a charge).
    fn same_mouse(&self, o: &Sample) -> bool {
        self.d.is_empty() || o.d.is_empty() || self.d == o.d
    }
}

pub struct History {
    path: PathBuf,
    samples: Mutex<Vec<Sample>>,
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

impl History {
    pub fn load(path: PathBuf) -> Self {
        let samples = std::fs::read_to_string(&path).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
        History { path, samples: Mutex::new(samples) }
    }

    /// A reading of mouse `driver` (caps id); `charging` is `State::charging()` (the cable counts).
    pub fn record(&self, percent: Option<u8>, charging: bool, driver: &str) {
        let s = Sample { t: now(), p: percent, c: charging, d: driver.to_string() };
        let mut v = self.samples.lock().unwrap();
        if let Some(last) = v.last() {
            if last.p == s.p && last.c == s.c && last.d == s.d && s.t.saturating_sub(last.t) < HEARTBEAT_SECS {
                return;
            }
        }
        let cutoff = s.t.saturating_sub(KEEP_SECS);
        v.push(s);
        v.retain(|x| x.t >= cutoff);
        let extra = v.len().saturating_sub(MAX_SAMPLES);
        v.drain(..extra);
        crate::prefs::save(&self.path, &*v);
    }

    /// Danger zone: forget the battery history.
    pub fn clear(&self) {
        let mut v = self.samples.lock().unwrap();
        v.clear();
        crate::prefs::save(&self.path, &*v);
    }

    /// Samples of the last `secs` of mouse `driver` (and old ones without an id), for the chart and daily use in
    /// the window; "" = every mouse.
    pub fn since(&self, secs: u64, driver: &str) -> Vec<Sample> {
        let cutoff = now().saturating_sub(secs);
        self.samples.lock().unwrap().iter().filter(|s| s.t >= cutoff && (driver.is_empty() || s.d.is_empty() || s.d == driver)).cloned().collect()
    }

    pub fn estimate_hours(&self) -> Option<f64> {
        estimate_hours(&self.samples.lock().unwrap())
    }

    pub fn calib(&self) -> Option<Calib> {
        calib(&self.samples.lock().unwrap())
    }
}

/// How far the time-left estimate is: usage minutes and level drop of the current discharge run
/// (the window shows "ready in about …" from this). None while charging or with no level.
#[derive(serde::Serialize, Clone, Copy, Debug, PartialEq)]
pub struct Calib {
    pub used_min: u32,
    pub drop: u8,
}

pub fn calib(samples: &[Sample]) -> Option<Calib> {
    let (hours, drop, _) = discharge_run(samples)?;
    if ready(hours, drop) || learned(samples).is_some() {
        return None; // an estimate is already shown
    }
    Some(Calib { used_min: (hours * 60.0) as u32, drop: drop.max(0.0) as u8 })
}

/// Hours left at the current drain rate (usage time only). Uses the latest discharge run once it has at least
/// 1 h of usage and a 3-point drop; before that, the rate of the last 7 days of use (earlier runs too).
pub fn estimate_hours(samples: &[Sample]) -> Option<f64> {
    let (hours, drop, now_p) = discharge_run(samples)?;
    let (hours, drop) = if ready(hours, drop) { (hours, drop) } else { learned(samples)? };
    Some(now_p / (drop / hours))
}

fn ready(hours: f64, drop: f64) -> bool {
    hours >= 1.0 && drop >= 3.0
}

/// Usage hours and level drop over every discharging stretch of the last LEARN_SECS. None if too little.
fn learned(samples: &[Sample]) -> Option<(f64, f64)> {
    let last = samples.last()?;
    let cutoff = last.t.saturating_sub(LEARN_SECS);
    let from = samples.iter().position(|s| s.t >= cutoff)?;
    // only this mouse's drain rate (another mouse drains at its own)
    let mine: Vec<Sample> = samples[from..].iter().filter(|s| s.same_mouse(last)).cloned().collect();
    let (used, drop) = usage(&mine);
    let (hours, drop) = (used as f64 / 3600.0, drop as f64);
    ready(hours, drop).then_some((hours, drop))
}

/// Time and drop summed over the same windows, discharging only: a gap (mouse used on another PC, PC off
/// overnight) has no usage time, so what drained during it must not count as drop either.
fn usage(samples: &[Sample]) -> (u64, i64) {
    let (mut used, mut drop) = (0u64, 0i64);
    for w in samples.windows(2) {
        if let ([a, b], false, false, true) = (w, w[0].c, w[1].c, w[0].same_mouse(&w[1])) {
            if let (Some(pa), Some(pb), true) = (a.p, b.p, b.t - a.t <= MAX_GAP_SECS) {
                used += b.t - a.t;
                drop += pa as i64 - pb as i64;
            }
        }
    }
    (used, drop)
}

/// Latest discharge run: (usage hours, level drop, level now). Gaps (PC off / app closed) are not usage.
fn discharge_run(samples: &[Sample]) -> Option<(f64, f64, f64)> {
    let last = samples.last()?;
    if last.c {
        return None;
    }
    let now_p = last.p?;
    // walk back while discharging
    let mut start = samples.len() - 1;
    while start > 0 && !samples[start - 1].c && samples[start - 1].p.is_some() && samples[start - 1].same_mouse(&samples[start]) {
        start -= 1;
    }
    let (used, drop) = usage(&samples[start..]);
    Some((used as f64 / 3600.0, drop as f64, now_p as f64))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(points: &[(u64, Option<u8>, bool)]) -> Vec<Sample> {
        points.iter().map(|&(t, p, c)| Sample { t, p, c, d: String::new() }).collect()
    }

    #[test]
    fn another_mouse_is_not_a_drain() {
        // Spirit: 2 h of use 80 -> 70 (5 %/h), then a Logitech at 40 % takes over for 2 h, 40 -> 38
        let mut v: Vec<Sample> = (0..=12)
            .map(|i| Sample { t: i * 600, p: Some(80 - (i * 10 / 12) as u8), c: false, d: "spirit".into() })
            .collect();
        v.last_mut().unwrap().p = Some(70);
        v.extend((1..=12).map(|i| Sample { t: 7200 + i * 600, p: Some(40 - (i * 2 / 12) as u8), c: false, d: "logitech".into() }));
        // the 70 -> 40 jump is not usage, and the Logitech's run starts at its own first sample
        let (hours, drop, now_p) = discharge_run(&v).unwrap();
        assert_eq!((hours, drop, now_p), (110.0 / 60.0, 2.0, 38.0));
        // its estimate learns from its own runs only: 2 points over 110 min is not enough yet
        assert_eq!(estimate_hours(&v), None);
        // old samples without an id still count with anything
        let old = run(&[(0, Some(60), false), (600, Some(59), false)]);
        assert!(old[0].same_mouse(&v[0]) && v[0].same_mouse(&old[1]));
        assert!(!v[0].same_mouse(v.last().unwrap()));
    }

    #[test]
    fn old_file_without_mouse_id_loads() {
        let v: Vec<Sample> = serde_json::from_str(r#"[{"t":1,"p":50,"c":false}]"#).unwrap();
        assert_eq!(v[0].d, "");
        // and an id-less sample is written without the field
        assert_eq!(serde_json::to_string(&v[0]).unwrap(), r#"{"t":1,"p":50,"c":false}"#);
    }

    #[test]
    fn estimate() {
        // 10 % over 2 h of steady use (sample every 10 min) at 50 % -> 10 h left
        let mut pts: Vec<_> = (0..=12).map(|i| (i * 600, Some(60 - (i * 10 / 12) as u8), false)).collect();
        pts.last_mut().unwrap().1 = Some(50);
        let h = estimate_hours(&run(&pts)).unwrap();
        assert!((h - 10.0).abs() < 0.01, "{h}");
        // an 8-hour gap (PC off) does not count as usage
        let gap = run(&[(0, Some(60), false), (600, Some(59), false), (30_000, Some(58), false), (30_600, Some(57), false)]);
        assert_eq!(estimate_hours(&gap), None); // only 20 min of usage
        // charging, or a run that starts after charging
        assert_eq!(estimate_hours(&run(&[(0, None, true)])), None);
        // after charging: 90 % -> 70 % over 2 h (sample every 10 min) -> 10/h -> 7 h
        let mut pts = vec![(0, None, true)];
        pts.extend((0..=12).map(|i| (600 + i * 600, Some(90 - (i * 20 / 12) as u8), false)));
        let after = run(&pts);
        assert!((estimate_hours(&after).unwrap() - 7.0).abs() < 0.01);
        // progress while the estimate is not ready yet: 20 min of use, 2 points down (the point lost in the gap does not count)
        assert_eq!(calib(&gap), Some(Calib { used_min: 20, drop: 2 }));
        assert_eq!(calib(&run(&[(0, None, true)])), None);
    }

    #[test]
    fn earlier_runs_carry_over_a_charge() {
        // yesterday: 2 h of use, 90 -> 80 (5 %/h); then charged; now 10 min after unplugging at 100 %
        let mut pts: Vec<_> = (0..=12).map(|i| (i * 600, Some(90 - (i * 10 / 12) as u8), false)).collect();
        pts.last_mut().unwrap().1 = Some(80);
        pts.push((7300, None, true));
        pts.push((20_000, Some(100), false));
        pts.push((20_600, Some(100), false));
        let v = run(&pts);
        let h = estimate_hours(&v).unwrap();
        // straight away: 10 points over yesterday's 120 min plus today's 10 min of use
        assert!((h - 100.0 / (10.0 / (130.0 / 60.0))).abs() < 0.01, "{h}");
        assert_eq!(calib(&v), None); // nothing to wait for
        // older than 7 days does not count
        let mut old = pts.clone();
        for p in old.iter_mut().skip(13) {
            p.0 += 8 * 24 * 3600;
        }
        assert_eq!(estimate_hours(&run(&old)), None);
    }

    #[test]
    fn gap_drop_not_counted() {
        // 80 -> 79 over 1 h, then 12 h away while the mouse drains to 60 on another PC, then 10 more min at 60:
        // only 1 point over 70 min was seen, so no estimate yet (it used to say ~3.5 h)
        let mut pts: Vec<_> = (0..=6).map(|i| (i * 600, Some(if i < 6 { 80 } else { 79 }), false)).collect();
        pts.push((3600 + 12 * 3600, Some(60), false));
        pts.push((3600 + 12 * 3600 + 600, Some(60), false));
        let v = run(&pts);
        assert_eq!(estimate_hours(&v), None);
        assert_eq!(calib(&v), Some(Calib { used_min: 70, drop: 1 }));
        // 2 h more use down to 57 %: 4 points over 190 min of usage, the gap still left out
        let t0 = 3600 + 12 * 3600 + 600;
        let mut more = pts.clone();
        more.extend((1..=12).map(|i| (t0 + i * 600, Some(60 - (i * 3 / 12) as u8), false)));
        let h = estimate_hours(&run(&more)).unwrap();
        assert!((h - 57.0 / (4.0 / (190.0 / 60.0))).abs() < 0.01, "{h}");
    }
}
