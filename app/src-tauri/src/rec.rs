//! "Rekam lalu lintas mouse": a recorder of what the drivers send and receive, for a mouse we do not have. The user
//! starts it, tries what fails and sends the text; replay.rs plays it in a test.
//!
//! It sits behind `hid::Device` and never sends anything itself. Off by default (one atomic load per call), in memory
//! only, stops by itself after `LIMIT` or `MAX` characters. What each frame may show is decided in driver/privacy.rs;
//! traffic outside a driver call of the worker is not recorded at all, and neither are the reports of the plain mouse,
//! keyboard and media collections.
//!
//! The lines after the report:
//! ```text
//! K2 373B:10C9 mi=1 col=3 FF02/0002 in=17 out=17 feat=0 "Nearlink Mouse Dongle"      a HID collection
//! 1204 atk-3395 K2 write 08 [08 03 00*14 4A] -> ok                                   ms, driver, collection, call, id
//! 1210 atk-3395 K2 read 08 -> ok [08 03 00*3 01 01 00*9 48]
//! 1300 atk-3395 K2 read -> kosong x12                                                nothing arrived, 12 times
//! 1310 atk-3395 K2 write 08 [08 07 00 03 00 0A][disembunyikan, 11 byte] -> ok
//! 1400 == terapkan setting: ok ==                                                    what the app did
//! ```
//! `00*14` = fourteen zeros, `x3` = the same line three times, `~` = private bytes in it are shown as zero.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::driver::privacy::{self, Memory, See};
use crate::hid::Collection;

pub const LIMIT: Duration = Duration::from_secs(180);
const MAX: usize = 400_000;
/// Answers may come this long after a macro or a save was done.
const LATE: Duration = Duration::from_millis(1500);
/// Between the report and the recording; replay.rs starts here.
pub const HEAD: &str = "== Rekaman lalu lintas mouse ==";

static ON: AtomicBool = AtomicBool::new(false);
static REC: Mutex<Option<Rec>> = Mutex::new(None);

thread_local! {
    /// The driver the worker is running now: (caps id, type name).
    static WHO: Cell<Option<(&'static str, &'static str)>> = const { Cell::new(None) };
    /// A macro, a save or a driver report is under way.
    static STRICT: Cell<u32> = const { Cell::new(0) };
    #[cfg(test)]
    static MINE: Cell<bool> = const { Cell::new(false) };
    /// When the latest of those ended.
    static ENDED: RefCell<Option<Instant>> = const { RefCell::new(None) };
}

struct Rec {
    /// Which recording since the app started (from 1), for `status_of`.
    number: u32,
    start: Instant,
    out: String,
    /// Device paths by K number; never written down.
    paths: Vec<String>,
    memory: HashMap<&'static str, Memory>,
    /// The latest line without its time, and how often it came.
    last: (String, u32),
    used: Vec<(&'static str, &'static str)>,
    ended: Option<&'static str>,
    /// With the report, once it was asked for.
    full: Option<String>,
}

/// For the window. `state`: "idle", "recording", or "done" (its text is kept until `cancel` or a new start).
/// `ended`: what stopped it, "user", "time" or "size".
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Status {
    pub state: &'static str,
    pub secs: u64,
    pub max_secs: u64,
    pub ended: Option<&'static str>,
}

pub fn on() -> bool {
    // tests run side by side: only the one that started the recording is in it
    #[cfg(test)]
    if !MINE.get() {
        return false;
    }
    ON.load(Ordering::Relaxed)
}

/// The recording, unless it is off or has just come to its end.
fn with(f: impl FnOnce(&mut Rec)) {
    let mut g = REC.lock().unwrap_or_else(|e| e.into_inner());
    let Some(r) = g.as_mut().filter(|r| r.ended.is_none()) else { return };
    if on() && r.start.elapsed() < LIMIT {
        f(r);
        if r.out.len() < MAX {
            return;
        }
        r.end("size");
    } else if on() {
        r.end("time");
    }
}

impl Rec {
    fn end(&mut self, why: &'static str) {
        self.flush();
        self.ended = Some(why);
        ON.store(false, Ordering::Relaxed);
    }

    fn flush(&mut self) {
        let (_, n) = std::mem::take(&mut self.last);
        if n > 1 {
            self.out.truncate(self.out.trim_end().len());
            self.out += &format!(" x{n}\n");
        }
    }

    /// One line; the same one again only counts.
    fn line(&mut self, text: String) {
        if self.last.0 == text {
            self.last.1 += 1;
            return;
        }
        self.flush();
        self.out += &format!("{} {text}\n", self.start.elapsed().as_millis());
        self.last = (text, 1);
    }

    /// The K number of `path`; a collection not listed at the start (plugged in since) gets its line now.
    fn number(&mut self, path: &str, c: Collection) -> usize {
        if let Some(i) = self.paths.iter().position(|p| p == path) {
            return i + 1;
        }
        self.flush();
        self.collection(path, c, "");
        self.paths.len()
    }

    fn collection(&mut self, path: &str, c: Collection, name: &str) {
        self.paths.push(path.to_string());
        let (vid, pid) = crate::hid::path_ids(path).unwrap_or_default();
        let part = |v: Option<u8>| v.map_or("-".into(), |v| v.to_string());
        let name = crate::report::clean(&name.replace(['"', '\n', '\r'], " "));
        self.out += &format!(
            "K{} {vid:04X}:{pid:04X} mi={} col={} {:04X}/{:04X} in={} out={} feat={} \"{name}\"\n",
            self.paths.len(),
            part(crate::hid::interface_of(path)),
            part(crate::hid::col_of(path)),
            c.page,
            c.usage,
            c.in_len,
            c.out_len,
            c.feature_len,
        );
    }
}

/// The collections of every mouse-like device, for `start`. Listed with query-only access.
pub fn plugged() -> Vec<(String, Collection, String)> {
    let known: Vec<(u16, u16)> = crate::driver::caps_all().iter().flat_map(|c| c.usb_ids.iter().copied()).collect();
    let mut out = Vec::new();
    for (vid, pid) in crate::hid::present_ids() {
        let cols: Vec<_> = crate::hid::collections(vid, pid);
        let d = crate::driver::SeenDevice { vid, pid, name: String::new(), collections: cols.iter().map(|(_, c)| (None, *c)).collect() };
        if known.contains(&(vid, pid)) || crate::driver::worth_listing(&d) {
            let names = crate::hid::product_strings(&cols);
            out.extend(cols.into_iter().zip(names).map(|((p, c), name)| (p, c, name)));
        }
    }
    out
}

/// Starts over with the collections that are plugged in now, and gives the number of the new recording.
/// None = one is running already, and goes on.
pub fn start(cols: impl FnOnce() -> Vec<(String, Collection, String)>) -> Option<u32> {
    static COUNT: AtomicU32 = AtomicU32::new(0);
    let running = |r: &Option<Rec>| r.as_ref().is_some_and(|r| r.ended.is_none());
    if status().state == "recording" {
        return None;
    }
    let cols = cols(); // takes a moment: not under the lock
    let mut g = REC.lock().unwrap_or_else(|e| e.into_inner());
    if running(&g) {
        return None; // a second click meanwhile
    }
    let number = COUNT.fetch_add(1, Ordering::Relaxed) + 1;
    let mut r = Rec {
        number,
        start: Instant::now(),
        out: String::new(),
        paths: Vec::new(),
        memory: HashMap::new(),
        last: Default::default(),
        used: Vec::new(),
        ended: None,
        full: None,
    };
    for (path, c, name) in cols {
        r.collection(&path, c, &name);
    }
    *g = Some(r);
    #[cfg(test)]
    MINE.set(true);
    ON.store(true, Ordering::Relaxed);
    Some(number)
}

/// Ends the recording and gives its text (without the report); None = there is none. The text stays until `cancel`.
pub fn stop() -> Option<String> {
    ON.store(false, Ordering::Relaxed);
    let mut g = REC.lock().unwrap_or_else(|e| e.into_inner());
    let r = g.as_mut()?;
    if r.ended.is_none() {
        r.end("user");
    }
    let mut out = format!("\n{HEAD}\n");
    match r.ended {
        Some("size") => out += "Berhenti sendiri: ukuran maksimal tercapai.\n",
        Some("time") => out += "Berhenti sendiri: batas waktu 3 menit.\n",
        _ => {}
    }
    for (id, driver) in &r.used {
        out += &format!("Disembunyikan untuk {id}: {}\n", privacy::rule(driver).map_or("semua isi", |r| r.hides));
    }
    Some(out + &r.out)
}

/// `stop`, with the report in front of it. Asked for again, it is the same text (the mouse is not read twice).
pub fn finish(report: impl FnOnce() -> String) -> Option<String> {
    let kept = |t: Option<String>| {
        let mut g = REC.lock().unwrap_or_else(|e| e.into_inner());
        let r = g.as_mut()?;
        r.full = r.full.take().or(t);
        r.full.clone()
    };
    if let Some(t) = kept(None) {
        return Some(t);
    }
    let text = stop()?;
    // not under the lock: the worker answers the report
    let full = report() + &text;
    kept(Some(full.clone())).or(Some(full))
}

pub fn cancel() {
    ON.store(false, Ordering::Relaxed);
    *REC.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn status() -> Status {
    status_if(|_| true)
}

/// `status` of the recording with this number: "idle" once it was cancelled, also when a newer one runs.
pub fn status_of(number: u32) -> Status {
    status_if(|r| r.number == number)
}

fn status_if(wanted: impl Fn(&Rec) -> bool) -> Status {
    with(|_| {}); // the time limit also counts when nothing goes over
    let g = REC.lock().unwrap_or_else(|e| e.into_inner());
    let r = g.as_ref().filter(|r| wanted(r));
    let (state, secs) = match r {
        None => ("idle", 0),
        Some(r) if r.ended.is_none() => ("recording", r.start.elapsed().as_secs()),
        Some(_) => ("done", 0),
    };
    Status { state, secs, max_secs: LIMIT.as_secs(), ended: r.and_then(|r| r.ended) }
}

/// While it lives, traffic on this thread belongs to `driver`.
pub struct Scope(Option<(&'static str, &'static str)>);

pub fn driver(id: &'static str, type_name: &'static str) -> Scope {
    Scope(WHO.replace(Some((id, type_name))))
}

impl Drop for Scope {
    fn drop(&mut self) {
        WHO.set(self.0);
    }
}

/// The driver running on this thread.
#[cfg(test)]
pub fn who() -> Option<&'static str> {
    WHO.get().map(|w| w.1)
}

/// While it lives (and a moment longer), only frames marked safe are shown.
pub struct Strict(());

pub fn strict() -> Strict {
    STRICT.set(STRICT.get() + 1);
    Strict(())
}

impl Drop for Strict {
    fn drop(&mut self) {
        STRICT.set(STRICT.get() - 1);
        ENDED.set(Some(Instant::now()));
    }
}

/// What the app did. Text in quotes may be a name the user gave (a macro) and bytes in brackets a hidden frame: both go.
pub fn mark(text: &str) {
    if !on() {
        return;
    }
    let text = text.split('"').enumerate().map(|(i, p)| if i % 2 == 1 { "***" } else { p }).collect::<Vec<_>>().join("\"");
    // a refused frame in an error text ("frame [08, 07, ..] tidak ada di whitelist") may be one that is hidden
    let mut parts = text.split('[');
    let mut out = parts.next().unwrap_or_default().to_string();
    for p in parts {
        out += "[..]";
        out += p.split_once(']').map_or("", |(_, rest)| rest);
    }
    let out = crate::report::clean(&out.replace(['\n', '\r'], " "));
    with(|r| r.line(format!("== {out} ==")));
}

/// Marks how `what` ended.
pub fn mark_result<T>(what: &str, r: &Result<T, String>) {
    match r {
        Ok(_) => mark(&format!("{what}: ok")),
        Err(e) => mark(&format!("{what}: GAGAL: {e}")),
    }
}

/// One call on an open collection, after it was done. `sent`: the report that went out; `got`: what came back.
pub fn call(path: &str, c: Collection, call: &str, id: Option<u8>, sent: Option<&[u8]>, got: Result<Option<&[u8]>, &str>) {
    if !on() {
        return;
    }
    let Some((name, driver)) = WHO.get() else { return };
    // Windows' own mouse, keyboard, keypad and media collections: movement, clicks and typing
    if call == "read" && matches!((c.page, c.usage), (1, 2 | 6 | 7) | (0x0C, _)) {
        return;
    }
    let strict = STRICT.get() > 0 || ENDED.with_borrow(|t| t.is_some_and(|t| t.elapsed() < LATE));
    with(|r| {
        if !r.used.iter().any(|u| u.0 == name) {
            r.used.push((name, driver));
        }
        let k = r.number(path, c);
        let m = r.memory.entry(name).or_default();
        let mut show = |out: bool, b: &[u8]| {
            let mut b = b.to_vec();
            let real = b.clone();
            let see = match privacy::look(driver, m, out, &mut b) {
                See::Show if strict => See::Head(0),
                see => see,
            };
            let n = match see {
                See::Drop => return None,
                See::Head(n) => n.min(b.len()),
                _ => b.len(),
            };
            let mut t = if n > 0 { format!("[{}]", bytes(&b[..n])) } else { String::new() };
            if n < b.len() {
                t += &format!("[disembunyikan, {} byte]", b.len() - n);
            }
            // not how many: the length of a name is nobody's business either
            if b[..n] != real[..n] {
                t.push('~');
            }
            Some(t)
        };
        let mut line = format!("{name} K{k} {call}");
        if let Some(id) = id {
            line += &format!(" {id:02X}");
        }
        if let Some(b) = sent {
            let Some(t) = show(true, b) else { return };
            line += &format!(" {t}");
        }
        line += &match got {
            Err(e) => format!(" -> GAGAL: {e}"),
            Ok(None) => " -> ok".into(),
            Ok(Some([])) => " -> kosong".into(),
            Ok(Some(b)) => match show(false, b) {
                Some(t) => format!(" -> ok {t}"),
                None => return,
            },
        };
        r.line(line);
    });
}

/// "08 03 00*14 4A"
fn bytes(b: &[u8]) -> String {
    let mut out = Vec::new();
    for run in b.chunk_by(|a, b| a == b && *a == 0) {
        match run.len() {
            n if n > 2 => out.push(format!("00*{n}")),
            _ => out.extend(run.iter().map(|b| format!("{b:02X}"))),
        }
    }
    out.join(" ")
}

/// Tests that record take turns: there is one recording at a time.
#[cfg(test)]
pub static TURN: Mutex<()> = Mutex::new(());

#[cfg(test)]
mod tests {
    use super::*;

    const CFG: Collection = Collection { page: 0xFF02, usage: 2, in_len: 17, out_len: 17, feature_len: 0 };
    const ATK: &str = "wispmouse::driver::compx_brands::CompxBrand";
    const PATH: &str = r"\\?\hid#vid_373b&pid_10c9&mi_01&col03#7&1a2b3c&0&0002#{4d1e55b2}";

    fn begin(cols: Vec<(String, Collection, String)>) {
        cancel();
        assert!(start(|| cols).is_some());
    }

    fn turn() -> std::sync::MutexGuard<'static, ()> {
        TURN.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[test]
    fn nothing_is_kept_when_off_or_outside_a_driver() {
        let _t = turn();
        cancel();
        let _d = driver("atk-3395", ATK);
        call(PATH, CFG, "write", Some(8), Some(&[8, 3]), Ok(None));
        mark("x");
        assert_eq!((stop(), status().state), (None, "idle"));

        begin(vec![(PATH.into(), CFG, "Nearlink \"Mouse\"".into())]);
        assert_eq!((status().state, status().max_secs), ("recording", 180));
        assert!(start(|| panic!("a running one goes on")).is_none() && status().state == "recording");
        drop(_d);
        call(PATH, CFG, "read", Some(8), None, Ok(Some(&[8, 0xC1, 1])));
        let t = stop().unwrap();
        assert!(t.contains("K1 373B:10C9 mi=1 col=3 FF02/0002 in=17 out=17 feat=0 \"Nearlink  Mouse \""), "{t}");
        assert!(!t.contains("read") && !t.contains("1a2b3c") && !t.contains("hid#"), "{t}");
        assert_eq!((status().state, status().ended), ("done", Some("user")));
        assert_eq!(finish(|| "laporan".into()), Some(format!("laporan{t}")));
        assert_eq!(finish(|| panic!("read twice")), Some(format!("laporan{t}")));
        cancel();
        assert_eq!((finish(String::new), status().state), (None, "idle"));
    }

    /// Cancelled and started again at once: who waits for the end of the first one does not wait for the second.
    #[test]
    fn a_recording_is_told_apart_from_the_next_one() {
        let _t = turn();
        cancel();
        let first = start(Vec::new).unwrap();
        assert_eq!(status_of(first), status());
        cancel();
        let second = start(Vec::new).unwrap();
        assert_eq!((status_of(first).state, status_of(second).state, status().state), ("idle", "recording", "recording"));
        stop();
        assert_eq!((status_of(first).ended, status_of(second).ended), (None, Some("user")));
        cancel();
    }

    #[test]
    fn lines_repeat_marks_and_clicks() {
        let _t = turn();
        begin(vec![]);
        let _d = driver("atk-3395", ATK);
        for _ in 0..5 {
            call(PATH, CFG, "read", None, None, Ok(Some(&[])));
        }
        call(PATH, CFG, "write", Some(8), None, Err("menulis ke device gagal (kode 1)"));
        for page in [(1, 2), (1, 6), (0x0C, 1)] {
            call("m", Collection { page: page.0, usage: page.1, ..CFG }, "read", Some(1), None, Ok(Some(&[1, 5, 5])));
        }
        mark_result::<()>("unggah macro", &Err("macro \"Rahasiaku\" terlalu panjang [08, 07]".into()));
        let t = stop().unwrap();
        assert!(t.contains("K1 read -> kosong x5\n") && t.contains("write 08 -> GAGAL: menulis ke device gagal (kode 1)\n"), "{t}");
        assert!(t.contains("== unggah macro: GAGAL: macro \"***\" terlalu panjang [..] ==") && !t.contains("Rahasiaku"), "{t}");
        assert!(!t.contains("05 05") && t.contains("Disembunyikan untuk atk-3395: isi dan nama macro"), "{t}");
    }

    #[test]
    fn strict_hides_all_but_safe_frames() {
        let _t = turn();
        begin(vec![]);
        let _d = driver("atk-3395", ATK);
        let f = |cmd: u8, v: u8| [8, cmd, 0, 0, 0, 1, v, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x55u8.wrapping_sub(9).wrapping_sub(cmd).wrapping_sub(v)];
        let s = strict();
        call(PATH, CFG, "write", Some(8), Some(&f(8, 0xAB)), Ok(None));
        call(PATH, CFG, "read", Some(8), None, Ok(Some(&f(3, 0xCD))));
        drop(s);
        call(PATH, CFG, "read", Some(8), None, Ok(Some(&f(8, 0xAB)))); // late
        ENDED.set(None);
        call(PATH, CFG, "write", Some(8), Some(&f(8, 0xEF)), Ok(None));
        let t = stop().unwrap();
        assert!(!t.contains("AB") && t.contains("CD") && t.contains("EF"), "{t}");
        assert!(t.contains("write 08 [disembunyikan, 17 byte] -> ok"), "{t}");
    }

    /// A Logitech profile sector with a name goes over the whole path.
    #[test]
    fn a_profile_name_is_never_recorded() {
        let _t = turn();
        begin(vec![]);
        let _d = driver("logitech", "wispmouse::driver::logitech::Logitech");
        let c = Collection { page: 0xFF00, usage: 2, in_len: 20, out_len: 20, feature_len: 0 };
        let frame = |fi: u8, func: u8, d: &[u8]| {
            let mut f = vec![0x11, 1, fi, func << 4 | 0xA];
            f.extend(d);
            f.resize(20, 0);
            f
        };
        let ask = |q: Vec<u8>, a: Vec<u8>| {
            call(PATH, c, "write", Some(0x11), Some(&q), Ok(None));
            call(PATH, c, "read", None, None, Ok(Some(&a)));
        };
        let mut sector = vec![0x33u8; 256];
        let name: Vec<u8> = "Kantor Rahasia".encode_utf16().flat_map(u16::to_le_bytes).collect();
        sector[0xA0..0xA0 + name.len()].copy_from_slice(&name);
        ask(frame(0, 0, &[0x81, 0]), frame(0, 0, &[9]));
        ask(frame(9, 0, &[]), frame(9, 0, &[1, 4, 1, 5, 1, 11, 16, 1, 0]));
        ask(frame(9, 5, &[0, 0, 0, 0]), frame(9, 5, &[0, 1, 1, 0, 0xFF, 0xFF, 0, 0]));
        for at in (0..256usize).step_by(16) {
            ask(frame(9, 5, &[0, 1, 0, at as u8]), frame(9, 5, &sector[at..at + 16]));
        }
        let t = stop().unwrap();
        assert!(t.contains("33 33") && t.contains("[11 01 09 5A 00*16]~\n") && !t.contains("4B 00 61") && !t.contains("61 00") && !t.contains("[disembunyikan"), "{t}");
    }

    #[test]
    fn stops_by_itself() {
        let _t = turn();
        begin(vec![]);
        for i in 0..MAX / 40 {
            mark(&format!("{i} xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx"));
        }
        assert_eq!(status(), Status { state: "done", secs: 0, max_secs: 180, ended: Some("size") });
        let t = stop().unwrap();
        assert!(t.len() < MAX + 1000 && t.contains("ukuran maksimal"));
        begin(vec![]);
        REC.lock().unwrap().as_mut().unwrap().start = Instant::now().checked_sub(LIMIT).unwrap();
        assert_eq!(status().ended, Some("time"));
        assert!(stop().unwrap().contains("3 menit"));
    }
}
