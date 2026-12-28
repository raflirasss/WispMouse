//! A recording (rec.rs) played as a mouse, so that a mouse only a friend owns can be tested. Tests only: main.rs has this
//! module under `cfg(test)`, and `hid.rs` asks it only there.
//!
//! The listed collections exist and nothing else is plugged in. A frame that is in the recording gets what followed it
//! there; the same frame again gets the next answer, the last one repeats. Any other frame, and one that is hidden in
//! the recording, gets no answer and is in `Replay::unknown`. A recorded error is returned as it was.
//!
//! A new recording: save the text the user sent as `src-tauri/recordings/<mouse>.txt` (above the recording: whose it is,
//! or its source and licence), then
//! ```ignore
//! let r = play(include_str!("../recordings/<mouse>.txt"));
//! let mut b = Bench::new();
//! assert!(b.connect(), "{:?}", b.state().error);
//! assert_eq!(b.state().settings.unwrap().dpi[0], 800);
//! assert_eq!(r.unknown(), [""; 0]);
//! ```

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use crate::driver::privacy::{self, Memory, See};
use crate::hid::Collection;
use crate::rec;

thread_local! {
    /// The mice plugged in now, in the order they came.
    static NOW: RefCell<Vec<Rc<RefCell<Mouse>>>> = const { RefCell::new(Vec::new()) };
}

struct Hid {
    path: String,
    c: Collection,
    name: String,
    /// Input reports (or read errors) not read yet.
    queue: VecDeque<Result<Vec<u8>, String>>,
    /// Opened with query-only access: Windows then takes feature reports, but no writes and no reads.
    query: bool,
}

type Answer = Result<Vec<u8>, String>;

/// One time a request went out.
#[derive(Default)]
struct Sent {
    result: Option<String>,
    /// Input reports up to the next request: (collection, report).
    reads: Vec<(usize, Answer)>,
    /// (collection, call, id) -> what it gave, in order.
    gets: HashMap<(usize, String, u8), Vec<Answer>>,
}

/// (collection, call, bytes).
type Request = (usize, String, Vec<u8>);

enum Source {
    /// The requests, each with every time it was sent; `start`: what came before the first one.
    Recording { start: Sent, sent: HashMap<Request, (usize, Vec<Sent>)>, current: Option<(Request, usize)>, opens: HashMap<usize, Vec<Option<String>>> },
    /// A mouse made up by a test: what comes back for each report sent, read as input or as feature report.
    Made(Box<dyn FnMut(usize, &[u8]) -> Vec<Vec<u8>>>),
    /// As `Made`, for a mouse that is asked and answers over the feature report without an ID (`feature_mouse`).
    Feature(Box<dyn FnMut(Option<&[u8]>) -> Vec<u8>>),
}

struct Mouse {
    hids: Vec<Hid>,
    source: Source,
    gets: HashMap<(usize, String, u8), usize>,
    memory: HashMap<&'static str, Memory>,
    unknown: Vec<String>,
}

/// The mouse is plugged in (on this thread) while this lives.
pub struct Replay(Rc<RefCell<Mouse>>);

impl Drop for Replay {
    fn drop(&mut self) {
        NOW.with_borrow_mut(|all| all.retain(|m| !Rc::ptr_eq(m, &self.0)));
    }
}

impl Replay {
    /// The frames that got no answer because the recording has none for them.
    pub fn unknown(&self) -> Vec<String> {
        self.0.borrow().unknown.clone()
    }

    fn plug(hids: Vec<Hid>, source: Source) -> Replay {
        let m = Mouse { hids, source, gets: HashMap::new(), memory: HashMap::new(), unknown: Vec::new() };
        let m = Rc::new(RefCell::new(m));
        NOW.with_borrow_mut(|all| all.push(m.clone()));
        Replay(m)
    }
}

/// Plugs in the mouse of a recording: the whole text the user sent. Panics on a line it does not understand.
pub fn play(text: &str) -> Replay {
    let (hids, source) = parse(text).unwrap_or_else(|e| panic!("rekaman tidak terbaca: {e}"));
    Replay::plug(hids, source)
}

/// Plugs in a made-up mouse with these collections.
pub fn made(vid: u16, pid: u16, cols: &[Collection], answer: impl FnMut(usize, &[u8]) -> Vec<Vec<u8>> + 'static) -> Replay {
    let n = next();
    let hids = cols.iter().enumerate().map(|(i, &c)| hid(n, vid, pid, Some(1), Some(i as u8 + 1), c, "Test".into())).collect();
    Replay::plug(hids, Source::Made(Box::new(answer)))
}

pub fn col(page: u16, usage: u16, in_len: u16, out_len: u16, feature_len: u16) -> Collection {
    Collection { page, usage, in_len, out_len, feature_len }
}

/// Plugs in a made-up mouse whose requests and answers are one feature report without an ID. `f` is the mouse on the other
/// end of the cable: `Some(data)` = this was sent to it (what it returns is not looked at), `None` = its report is asked for.
/// The zero Windows puts in front of the data is not there on either side.
pub fn feature_mouse(vid: u16, pid: u16, name: &str, cols: &[Collection], f: impl FnMut(Option<&[u8]>) -> Vec<u8> + 'static) -> Replay {
    let n = next();
    let hids = cols.iter().enumerate().map(|(i, &c)| hid(n, vid, pid, Some(1), Some(i as u8 + 1), c, name.into())).collect();
    Replay::plug(hids, Source::Feature(Box::new(f)))
}

/// The whole app on the mouse that is plugged in: connects, reads everything and applies `change` to the settings. The
/// states after both.
pub fn whole_app(change: impl FnOnce(&mut crate::protocol::Settings)) -> (crate::device::State, crate::device::State) {
    let mut b = crate::device::Bench::new();
    assert!(b.connect(), "{:?}", b.state());
    let was = b.state();
    assert!(was.connected && was.responding && was.error.is_none(), "{was:?}");
    let mut s = was.settings.clone().unwrap_or_else(|| panic!("no settings: {was:?}"));
    change(&mut s);
    let now = b.command(|r| crate::device::Cmd::ApplySettings(s, None, r)).unwrap();
    (was, now)
}

/// Drivers remember who answered on a path for some seconds, so every replayed mouse has its own.
fn next() -> u32 {
    static N: AtomicU32 = AtomicU32::new(0);
    N.fetch_add(1, Ordering::Relaxed)
}

fn hid(n: u32, vid: u16, pid: u16, mi: Option<u8>, col: Option<u8>, c: Collection, name: String) -> Hid {
    let mi = mi.map_or(String::new(), |m| format!("&mi_{m:02x}"));
    let part = col.map_or(String::new(), |c| format!("&col{c:02x}"));
    let path = format!(r"\\?\hid#vid_{vid:04x}&pid_{pid:04x}{mi}{part}#replay{n}&{}#", col.unwrap_or(0));
    Hid { path, c, name, queue: VecDeque::new(), query: false }
}

// ---------------------------------------------------------------- reading a recording

/// A report copied with the window in English (`inLang` in mousereport.ts): what is read here as Rust wrote it.
fn as_written(text: &str) -> String {
    const WORDS: [(&str, &str); 11] = [
        ("== Recording of the mouse traffic ==", rec::HEAD),
        (" -> FAILED: ", " -> GAGAL: "),
        (" -> empty", " -> kosong"),
        ("[hidden, ", "[disembunyikan, "),
        ("opening the device failed (code ", "membuka device gagal (kode "),
        ("writing to the device failed (code ", "menulis ke device gagal (kode "),
        ("reading the device failed (code ", "membaca device gagal (kode "),
        ("waiting for the device failed (code ", "menunggu device gagal (kode "),
        ("set feature failed (code ", "set feature gagal (kode "),
        ("get feature failed (code ", "get feature gagal (kode "),
        ("get input failed (code ", "get input gagal (kode "),
    ];
    WORDS.iter().fold(text.into(), |t, (en, id)| t.replace(en, id))
}

fn parse(text: &str) -> Result<(Vec<Hid>, Source), String> {
    let text = &as_written(text);
    let (_, body) = text.split_once(rec::HEAD).ok_or("tidak ada bagian rekaman")?;
    let n = next();
    let mut hids: Vec<Hid> = Vec::new();
    let mut start = Sent::default();
    let mut sent: HashMap<Request, (usize, Vec<Sent>)> = HashMap::new();
    let mut opens: HashMap<usize, Vec<Option<String>>> = HashMap::new();
    let mut last: Option<Request> = None;
    // while a hidden request is the latest one, what comes back belongs to nothing
    let mut lost = false;
    for line in body.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let bad = || line.to_string();
        if line.starts_with('K') {
            hids.push(collection_line(n, line).ok_or_else(bad)?);
            continue;
        }
        let Some((_, rest)) = line.split_once(' ').filter(|(ms, _)| ms.parse::<u64>().is_ok()) else {
            continue; // a note, or a line without a time
        };
        if rest.starts_with("==") {
            continue;
        }
        let (rest, times) = match rest.rsplit_once(" x").and_then(|(r, n)| n.parse::<usize>().ok().map(|n| (r, n))) {
            Some((r, n)) => (r, n.min(1000)),
            None => (rest, 1),
        };
        let (what, result) = rest.split_once(" -> ").ok_or_else(bad)?;
        let mut words = what.splitn(4, ' ');
        let _driver = words.next();
        let k = words.next().and_then(|k| k.strip_prefix('K')?.parse::<usize>().ok()).filter(|&k| k > 0 && k <= hids.len()).ok_or_else(bad)? - 1;
        let call = words.next().ok_or_else(bad)?.to_string();
        let more = words.next().unwrap_or("");
        let error = result.strip_prefix("GAGAL: ").map(String::from);
        for _ in 0..times {
            match call.as_str() {
                "open" | "open0" => opens.entry(k).or_default().push(error.clone()),
                "write" | "set_feature" => {
                    let frame = frame(more.split_once(' ').ok_or_else(bad)?.1).ok_or_else(bad)?;
                    lost = frame.is_none();
                    if let Some(f) = frame {
                        let key = (k, call.clone(), f);
                        sent.entry(key.clone()).or_default().1.push(Sent { result: error.clone(), ..Default::default() });
                        last = Some(key);
                    }
                }
                "read" | "get_feature" | "get_input" => {
                    let answer = match (&error, result.strip_prefix("ok ")) {
                        (Some(e), _) => Err(e.clone()),
                        (None, Some(f)) => match frame(f).ok_or_else(bad)? {
                            Some(f) => Ok(f),
                            None => continue, // hidden: as if nothing came
                        },
                        (None, None) => continue, // nothing arrived
                    };
                    let to = match &last {
                        _ if lost => continue,
                        Some(l) => sent.get_mut(l).and_then(|s| s.1.last_mut()).ok_or_else(bad)?,
                        None => &mut start,
                    };
                    if call == "read" {
                        to.reads.push((k, answer));
                    } else {
                        let id = u8::from_str_radix(more, 16).map_err(|_| bad())?;
                        to.gets.entry((k, call.clone(), id)).or_default().push(answer);
                    }
                }
                _ => return Err(bad()),
            }
        }
    }
    for (k, a) in std::mem::take(&mut start.reads) {
        hids[k].queue.push_back(a);
    }
    Ok((hids, Source::Recording { start, sent, current: None, opens }))
}

/// `K2 373B:10C9 mi=1 col=3 FF02/0002 in=17 out=17 feat=0 "name"`
fn collection_line(n: u32, line: &str) -> Option<Hid> {
    let (head, name) = line.split_once('"')?;
    let w: Vec<&str> = head.split_whitespace().collect();
    let hex = |s: &str| u16::from_str_radix(s, 16).ok();
    let val = |i: usize, key: &str| w.get(i)?.strip_prefix(key).map(str::to_string);
    let num = |i: usize, key: &str| val(i, key)?.parse::<u16>().ok();
    let part = |i: usize, key: &str| val(i, key).map(|v| v.parse::<u8>().ok());
    let (vid, pid) = w.get(1)?.split_once(':')?;
    let (page, usage) = w.get(4)?.split_once('/')?;
    let c = Collection { page: hex(page)?, usage: hex(usage)?, in_len: num(5, "in=")?, out_len: num(6, "out=")?, feature_len: num(7, "feat=")? };
    Some(hid(n, hex(vid)?, hex(pid)?, part(2, "mi=")?, part(3, "col=")?, c, name.trim_end_matches('"').into()))
}

/// `[08 03 00*14 4A]`; Some(None) = a part of it is hidden. "~" behind it: some bytes were set to zero.
fn frame(text: &str) -> Option<Option<Vec<u8>>> {
    if text.contains("[disembunyikan") {
        return Some(None);
    }
    let (inside, _) = text.trim().strip_prefix('[')?.split_once(']')?;
    let mut out = Vec::new();
    for w in inside.split_whitespace() {
        let (b, n) = w.split_once('*').map_or(Some((w, 1)), |(b, n)| Some((b, n.parse().ok()?)))?;
        out.extend(std::iter::repeat_n(u8::from_str_radix(b, 16).ok()?, n));
    }
    Some(Some(out))
}

// ---------------------------------------------------------------- what hid.rs asks

/// The mouse with this path; None = it is not plugged in.
fn mouse<T>(path: &str, f: impl FnOnce(&mut Mouse) -> T) -> Option<T> {
    let m = NOW.with_borrow(|all| all.iter().find(|m| m.borrow().at(path).is_some()).cloned())?;
    let mut m = m.borrow_mut();
    Some(f(&mut m))
}

/// A replayed mouse is plugged in on this thread.
pub fn on() -> bool {
    NOW.with_borrow(|all| !all.is_empty())
}

pub fn paths() -> Option<Vec<String>> {
    NOW.with_borrow(|all| (!all.is_empty()).then(|| all.iter().flat_map(|m| m.borrow().hids.iter().map(|h| h.path.clone()).collect::<Vec<_>>()).collect()))
}

/// `hid::unit_of`: every collection of one replayed mouse.
pub fn unit(path: &str) -> String {
    let ids = path.split('#').nth(1).unwrap_or("").split("&mi_").next().unwrap_or("");
    let n = path.split('#').nth(2).unwrap_or("").split('&').next().unwrap_or("");
    format!("{ids}#{n}")
}

pub fn collection(path: &str) -> Option<Collection> {
    mouse(path, |m| m.at(path).map(|k| m.hids[k].c))?
}

pub fn product(path: &str) -> Option<String> {
    mouse(path, |m| m.at(path).map(|k| m.hids[k].name.clone()))?
}

const GONE: &str = "membuka device gagal (kode 2)";

/// `query`: without the right to read and write.
pub fn open(path: &str, query: bool) -> Result<Collection, String> {
    mouse(path, |m| {
        let k = m.at(path).ok_or(GONE)?;
        let h = &mut m.hids[k];
        h.query = query;
        // Windows keeps the mouse and keyboard collections for itself (a recording has its own results)
        if !matches!(m.source, Source::Recording { .. }) && !query && h.c.page == 1 && matches!(h.c.usage, 2 | 6) {
            return Err("membuka device gagal (kode 5)".into());
        }
        if let Source::Recording { opens, .. } = &mut m.source {
            // the last result stays
            let list = opens.entry(k).or_default();
            let r = if list.len() > 1 { list.remove(0) } else { list.first().cloned().flatten() };
            if let Some(e) = r {
                return Err(e);
            }
        }
        Ok(m.hids[k].c)
    })
    .unwrap_or(Err(GONE.into()))
}

pub fn write(path: &str, b: &[u8]) -> Result<usize, String> {
    send(path, "write", b, |c| c.out_len, "menulis ke device").map(|_| b.len())
}

pub fn set_feature(path: &str, b: &[u8]) -> Result<(), String> {
    send(path, "set_feature", b, |c| c.feature_len, "set feature")
}

fn send(path: &str, call: &str, b: &[u8], room: fn(&Collection) -> u16, what: &str) -> Result<(), String> {
    mouse(path, |m| {
        let k = m.at(path).ok_or(format!("{what} gagal (kode 1167)"))?;
        // Windows' answer when the collection has no such report at all
        let room = room(&m.hids[k].c) as usize;
        if room == 0 {
            return Err(format!("{what} gagal (kode 1)"));
        }
        // and to what a recording made on a PC has as the result already
        if !matches!(m.source, Source::Recording { .. }) {
            if call == "write" && m.hids[k].query {
                return Err(format!("{what} gagal (kode 5)"));
            }
            if b.len() < room {
                return Err(format!("{what} gagal (kode 87)"));
            }
        }
        m.send(k, call, b)
    })
    .unwrap_or(Err(format!("{what} gagal (kode 1167)")))
}

pub fn get(path: &str, call: &str, id: u8) -> Result<Vec<u8>, String> {
    mouse(path, |m| {
        let k = m.at(path)?;
        m.get(k, call, id)
    })
    .flatten()
    .unwrap_or_else(|| Err(format!("{} gagal (kode 31)", call.replace('_', " "))))
}

/// The feature report with the ID in `buf[0]`, and Windows' count of it: without the zero in front of a report that has no ID.
pub fn get_feature(path: &str, buf: &mut [u8]) -> Result<usize, String> {
    let id = buf[0];
    let r = get(path, "get_feature", id)?;
    let n = r.len().min(buf.len());
    buf[..n].copy_from_slice(&r[..n]);
    Ok(n - usize::from(id == 0 && n > 0))
}

pub fn read(path: &str, buf: &mut [u8], ms: i32) -> Result<usize, String> {
    let r = mouse(path, |m| m.at(path).and_then(|k| m.hids[k].queue.pop_front())).flatten();
    match r {
        Some(Ok(b)) => {
            let n = b.len().min(buf.len());
            buf[..n].copy_from_slice(&b[..n]);
            mouse(path, |m| m.look(false, &b));
            Ok(n)
        }
        Some(Err(e)) => Err(e),
        None => {
            // nothing more will come; a driver that asks again until its time is up does so in small steps
            std::thread::sleep(Duration::from_millis(ms.clamp(0, 5) as u64));
            Ok(0)
        }
    }
}

impl Mouse {
    fn at(&self, path: &str) -> Option<usize> {
        self.hids.iter().position(|h| h.path == path)
    }

    /// The frame as a recording would show it: None = hidden there.
    fn look(&mut self, out: bool, b: &[u8]) -> Option<Vec<u8>> {
        let mut b = b.to_vec();
        let Some(driver) = rec::who() else { return Some(b) };
        match privacy::look(driver, self.memory.entry(driver).or_default(), out, &mut b) {
            See::Show | See::Safe => Some(b),
            See::Head(_) | See::Drop => None,
        }
    }

    fn send(&mut self, k: usize, call: &str, b: &[u8]) -> Result<(), String> {
        let shown = self.look(true, b);
        let echo = rec::who().and_then(|d| privacy::echoed(d, b));
        match &mut self.source {
            Source::Made(f) => {
                let answers = f(k, b);
                self.hids[k].queue.extend(answers.into_iter().map(Ok));
                Ok(())
            }
            Source::Feature(f) => {
                assert_eq!((call, b[0]), ("set_feature", 0), "not the report without an ID: {b:02X?}");
                f(Some(&b[1..]));
                Ok(())
            }
            Source::Recording { sent, current, .. } => {
                self.gets.clear();
                let key = shown.map(|f| (k, call.to_string(), f)).filter(|key| sent.contains_key(key));
                let Some(key) = key else {
                    *current = None;
                    self.unknown.push(format!("K{} {call} {}", k + 1, b.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")));
                    return Ok(());
                };
                let (at, times) = sent.get_mut(&key).unwrap();
                let i = (*at).min(times.len() - 1);
                *at += 1;
                for (to, answer) in &times[i].reads {
                    let mut answer = answer.clone();
                    if let (Some((q, r)), Ok(a)) = (echo, &mut answer) {
                        if a.len() > r {
                            a[r] = b[q];
                        }
                    }
                    self.hids[*to].queue.push_back(answer);
                }
                let result = times[i].result.clone();
                *current = Some((key, i));
                result.map_or(Ok(()), Err)
            }
        }
    }

    fn get(&mut self, k: usize, call: &str, id: u8) -> Option<Answer> {
        let key = (k, call.to_string(), id);
        if let Source::Feature(f) = &mut self.source {
            assert_eq!((call, id), ("get_feature", 0));
            return (self.hids[k].c.feature_len > 0).then(|| Ok([vec![0], f(None)].concat()));
        }
        let Source::Recording { start, sent, current, .. } = &self.source else { return self.hids[k].queue.pop_front() };
        let list = match current {
            Some((request, i)) => sent[request].1[*i].gets.get(&key),
            // a report nobody has to ask for first; after an unknown request it would be the answer to another one
            None if self.unknown.is_empty() => start.gets.get(&key),
            None => None,
        };
        let Some(list) = list else {
            self.unknown.push(format!("K{} {call} {id:02X}", k + 1));
            return None;
        };
        let at = self.gets.entry(key).or_default();
        let answer = list[(*at).min(list.len() - 1)].clone();
        *at += 1;
        if let Ok(b) = &answer {
            self.look(false, b);
        }
        Some(answer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::{Bench, Cmd};
    use crate::hid;
    use crate::prefs::Macro;
    use crate::protocol::{MacroEvent, MacroKind};
    use std::sync::Arc;
    use std::sync::Mutex;

    const A9: [(&str, u16); 4] = [
        (include_str!("../recordings/atk-a9-plus-nk-receiver.txt"), 0x10C9),
        (include_str!("../recordings/atk-a9-plus-nk-receiver-1.30.txt"), 0x10C9),
        (include_str!("../recordings/atk-a9-plus-nk-wired.txt"), 0x1115),
        (include_str!("../recordings/atk-a9-plus-nk-wired-1.30.txt"), 0x1115),
    ];

    /// OpenMouse's captures of the ATK A9 Plus NearLink. Version 1.0.6 wrote to the FF04 / 2 collection, which has no output
    /// report; the channel used since 1.0.7 connects.
    #[test]
    fn atk_a9_plus_nk_connects_only_on_the_new_channel() {
        for (text, pid) in A9 {
            let r = play(text);
            let old = hid::find_collection(0x373B, pid, None, 0xFF04, Some(2)).unwrap();
            let identify = [0x10, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x3D];
            let e = hid::Device::open(&old).unwrap().write_report(8, &identify).unwrap_err();
            assert_eq!(e, "menulis ke device gagal (kode 1)");

            let mut b = Bench::new();
            assert!(b.connect(), "{pid:04x}: {:?} {:?}", b.state().error, r.unknown());
            let st = b.state();
            assert!(st.connected && !st.unknown_model, "{st:?}");
            assert_eq!(st.cable, pid == 0x1115);
            // the captures hold a few requests only, so the full read stops at the first one they lack
            let lacks = if pid == 0x10C9 { "K3 write 08 03 00" } else { "K3 write 08 01 00" };
            assert!(r.unknown()[0].starts_with(lacks), "{:?}", r.unknown());
            assert_eq!(st.settings, None);
        }
    }

    const CFG: Collection = Collection { page: 0xFF02, usage: 2, in_len: 17, out_len: 17, feature_len: 0 };
    const OLD: Collection = Collection { page: 0xFF04, usage: 2, in_len: 0, out_len: 0, feature_len: 8 };

    fn seal(f: &mut [u8]) {
        f[16] = f[..16].iter().fold(0x55u8, |a, b| a.wrapping_sub(*b));
    }

    /// An A9 Plus NK with a whole memory, its values as in the captures.
    fn a9(log: Arc<Mutex<Vec<Vec<u8>>>>) -> Replay {
        let mut flash = vec![0xFFu8; 0x2000];
        let pair = |f: &mut Vec<u8>, a: usize, v: u8| (f[a], f[a + 1]) = (v, 0x55u8.wrapping_sub(v));
        for (a, v) in [(0, 1), (2, 1), (4, 0), (10, 1), (169, 2), (171, 0), (173, 12), (175, 0), (177, 0), (181, 0), (183, 6), (185, 0), (76, 0), (78, 128), (80, 3), (82, 0)] {
            pair(&mut flash, a, v);
        }
        for n in 0..8 {
            flash[12 + 4 * n..16 + 4 * n].copy_from_slice(&[0x1F, 0x1F, 0, 0x17]);
            flash[44 + 4 * n..48 + 4 * n].copy_from_slice(&[255, 0, 0, 0x56]);
        }
        for (n, k) in [[1u8, 1, 0], [1, 2, 0], [1, 4, 0], [1, 8, 0], [1, 16, 0], [2, 1, 0], [0, 0, 0], [0, 0, 0]].iter().enumerate() {
            flash[96 + 4 * n..99 + 4 * n].copy_from_slice(k);
            flash[99 + 4 * n] = 0x55u8.wrapping_sub(k[0]).wrapping_sub(k[1]).wrapping_sub(k[2]);
        }
        made(0x373B, 0x1115, &[CFG, OLD], move |_, f| {
            log.lock().unwrap().push(f.to_vec());
            let mut r = f.to_vec();
            let (a, n) = ((f[3] as usize) << 8 | f[4] as usize, f[5] as usize);
            match f[1] {
                7 => flash[a..a + n].copy_from_slice(&f[6..6 + n]),
                8 => r[6..6 + n].copy_from_slice(&flash[a..a + n]),
                0x10 => (r[6], r[7], r[9]) = (2, 83, 0xEE),
                1 => (r[10], r[11], r[12], r[14]) = (2, 83, 4, 0xEE),
                4 => (r[6], r[8], r[9]) = (100, 0x10, 0x9A),
                0x12 => (r[6], r[7]) = (1, 0x30),
                3 => r[6] = 1,
                _ => {}
            }
            seal(&mut r);
            vec![r]
        })
    }

    fn use_mouse(b: &mut Bench) -> Vec<Result<crate::device::State, String>> {
        assert!(b.connect(), "{:?}", b.state().error);
        let mut out = vec![Ok(b.state())];
        let mut s = b.state().settings.expect("setting");
        s.dpi[0] = 800;
        out.push(b.command(|r| Cmd::ApplySettings(s, None, r)));
        out
    }

    /// Recorded, written down, read again and played: the same mouse. And the macro and its name are nowhere in it.
    #[test]
    fn a_recording_plays_as_the_mouse_it_was_made_from() {
        let _t = rec::TURN.lock().unwrap_or_else(|e| e.into_inner());
        let log = Arc::new(Mutex::new(Vec::new()));
        let real = a9(log.clone());
        rec::cancel();
        assert!(rec::start(rec::plugged).is_some());
        let mut b = Bench::new();
        let was = use_mouse(&mut b);
        // Shift, then "rahasia"
        let events = [0xE1u8, 0x15, 0x04, 0x0B, 0x04, 0x16, 0x0C, 0x04]
            .iter()
            .flat_map(|&k| [true, false].map(|down| MacroEvent { kind: MacroKind::Key, down, code: k, delay: 37 }))
            .collect();
        let m = Macro { name: "KataSandiku".into(), events };
        let up = b.command(|r| Cmd::UploadMacro(vec![Some(m)], vec![], r));
        assert!(up.is_ok(), "{up:?}");
        drop(b);
        drop(real);
        let text = rec::stop().unwrap();
        assert!(was[1].is_ok(), "{:?}\n{text}", was[1]);
        assert_eq!(was[1].as_ref().unwrap().settings.as_ref().unwrap().dpi[0], 800);

        let macros: Vec<Vec<u8>> = log.lock().unwrap().iter().filter(|f| f[1] == 7 && f[3] >= 3).map(|f| f[6..6 + f[5] as usize].to_vec()).collect();
        assert!(!macros.is_empty(), "no macro went over");
        for d in macros.iter().filter(|d| d.iter().any(|&b| b != 0 && b != 0xFF)) {
            let hex = d.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
            assert!(!text.contains(&hex), "{hex} in\n{text}");
        }
        assert!(!text.contains("KataSandiku") && text.contains("[disembunyikan, "), "{text}");
        assert!(!text.contains(" EE"), "the unique number: {text}");
        assert!(text.contains("== simpan macro: ok =="), "{text}");

        let r = play(&text);
        let now = use_mouse(&mut Bench::new());
        for (was, now) in was.iter().zip(&now) {
            let (was, now) = (was.as_ref().unwrap(), now.as_ref().unwrap());
            assert_eq!((&was.settings, &was.buttons, &was.light, &was.battery, &was.limits), (&now.settings, &now.buttons, &now.light, &now.battery, &now.limits));
            assert_eq!(was.firmware.as_ref().map(|f| &f.name), now.firmware.as_ref().map(|f| &f.name));
        }
        assert_eq!(r.unknown(), [""; 0]);
    }

    /// A Dell Secure Link receiver with an MS900 on slot 1 (replies as the user's gave them, 61 %, 1600 DPI).
    fn ms900() -> Replay {
        let c = Collection { page: 0xFF01, usage: 1, in_len: 0, out_len: 0, feature_len: 32 };
        made(0x413C, 0x2119, &[c], |_, f| {
            let mut r = vec![0u8; 32];
            (r[0], r[1]) = (8, f[1]);
            match (f[1], f[2]) {
                (0x01, _) => r[0x1F] = 1,
                (0x0C, _) => r[5] = 3,
                (0x03, 1) => r[2..13].copy_from_slice(&[1, 1, 2, 0xEF, 0x91, 0x31, b'M', b'S', b'9', b'0', b'0']),
                (0x10, 1) => r[2..5].copy_from_slice(&[1, 61, 0x7B]),
                (0x14, 1) => r[2..13].copy_from_slice(&[1, 0x8D, 8, 0x40, 0x06, 0xE8, 3, 0x40, 0x1F, 100, 0]),
                (0x03, _) => {}
                _ => panic!("not expected: {f:02X?}"),
            }
            vec![r]
        })
    }

    /// The window waits for settings and buttons: both must be there, after another mouse and at the start of the app.
    /// Dell sets its buttons and firmware only in connect().
    #[test]
    fn dell_ms900_is_complete_after_another_mouse_and_at_the_start() {
        for other_first in [true, false] {
            let mut b = Bench::new();
            if other_first {
                let a9 = a9(Default::default());
                assert!(b.connect(), "{:?}", b.state().error);
                assert!(b.state().buttons.is_some() && b.state().firmware.is_some());
                drop(a9);
            }
            let _dell = ms900();
            assert!(b.connect(), "{:?}", b.state().error);
            let st = b.state();
            assert_eq!(st.settings.as_ref().map(|s| s.dpi[0]), Some(1600), "{st:?}");
            assert_eq!(st.battery.as_ref().and_then(|b| b.percent), Some(61));
            assert!(st.buttons.is_some(), "other mouse first: {other_first}");
            assert_eq!(st.firmware.as_ref().map(|f| (f.name.as_str(), f.max_dpi)), Some(("Dell MS900", 8000)));
        }
    }

    /// Whether this driver reads a feature report without an ID: `get_feature(0)`, or an ID from elsewhere while one of the
    /// report IDs it names is 0.
    fn asks_without_an_id(text: &str) -> bool {
        let zero_id = |line: &str| {
            let Some((name, value)) = line.split_once("const ").and_then(|(_, l)| l.split_once(": u8 = ")) else { return false };
            let report = ["R_", "RID", "REP"].iter().any(|p| name.starts_with(p)) || name.ends_with("_ID");
            report && matches!(value.split(';').next(), Some("0" | "0x0" | "0x00"))
        };
        text.contains("get_feature(0)") || text.contains("get_feature(") && text.lines().any(zero_id)
    }

    /// A mouse whose reports have no ID is read one byte off when a driver does not expect what Windows gives, and its own
    /// simulated mouse does not show that. So every such driver has a test over `feature_mouse` (or `made`).
    #[test]
    fn every_driver_without_report_ids_is_tested_through_windows() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/src/driver");
        let mut seen = 0;
        for f in std::fs::read_dir(dir).unwrap().map(|f| f.unwrap().path()).filter(|f| f.extension().is_some_and(|e| e == "rs")) {
            let text = std::fs::read_to_string(&f).unwrap();
            if asks_without_an_id(&text) {
                assert!(text.contains("through_windows()"), "{}: add a test like the one in gearhub.rs", f.display());
                seen += 1;
            }
        }
        assert!(seen >= 16, "{seen}");
        assert!(asks_without_an_id("pub const R_SHORT: u8 = 0x00; // none\nd.get_feature(report)"));
        assert!(!asks_without_an_id("const KEEP: u8 = 0;\nconst RID: u8 = 0x07;\nd.get_feature(RID)"));
    }

    /// What Windows does with every mouse, and `hid.rs` has to make up for.
    #[test]
    fn a_made_up_mouse_gets_what_windows_does() {
        let cols = [col(0xFF00, 1, 17, 17, 65), col(1, 2, 8, 0, 65)];
        let r = made(0x1234, 0x5678, &cols, |_, f| vec![f.to_vec()]);
        let paths: Vec<String> = hid::collections(0x1234, 0x5678).into_iter().map(|c| c.0).collect();
        // too short for the collection: refused as it is, taken once hid.rs has filled it up
        open(&paths[0], false).unwrap();
        assert_eq!(write(&paths[0], &[0, 7]).unwrap_err(), "menulis ke device gagal (kode 87)");
        let mut d = hid::Device::open(&paths[0]).unwrap();
        assert_eq!(d.write(&[0, 7]), Ok(17));
        let mut buf = [0xFFu8; 64];
        assert_eq!((d.read_timeout(&mut buf, 1), &buf[..3]), (Ok(17), &[0, 7, 0][..]));
        // 64 bytes without an ID: Windows counts 64, the driver gets the zero and all of them
        let data: Vec<u8> = (1..=64).collect();
        d.set_feature(0, &data).unwrap();
        assert_eq!(get_feature(&paths[0], &mut [0; 65]), Ok(64));
        d.set_feature(0, &data).unwrap();
        assert_eq!(d.get_feature(0).unwrap(), [&[0], &data[..]].concat());
        d.set_feature(5, &data).unwrap();
        assert_eq!(d.get_feature(5).unwrap(), [&[5], &data[..]].concat());
        // the mouse collection is Windows' own: feature reports only
        assert_eq!(hid::Device::open(&paths[1]).err().unwrap(), "membuka device gagal (kode 5)");
        let mut d = hid::Device::open_shared(&paths[1]).unwrap();
        d.set_feature(0, &data).unwrap();
        assert_eq!(d.get_feature(0).unwrap().len(), 65);
        drop(r);
    }

    #[test]
    fn reads_a_report_copied_in_english() {
        let en = "== Recording of the mouse traffic ==\n6 x K2 open -> FAILED: opening the device failed (code 5)\n12 x K1 read -> empty x3\n40 x K1 write 01 [01 09][hidden, 2 bytes] -> ok";
        let id = format!("{}\n6 x K2 open -> GAGAL: membuka device gagal (kode 5)\n12 x K1 read -> kosong x3\n40 x K1 write 01 [01 09][disembunyikan, 2 bytes] -> ok", rec::HEAD);
        assert_eq!(as_written(en), id);
    }

    #[test]
    fn answers_errors_and_unknown_frames() {
        let text = format!(
            "whose\n{}\nK1 1234:5678 mi=2 col=1 FF00/0001 in=4 out=4 feat=3 \"M\"\nK2 1234:5678 mi=- col=- 0001/0002 in=5 out=0 feat=0 \"\"\n\
             5 x K1 open -> ok\n6 x K2 open -> GAGAL: membuka device gagal (kode 5)\n\
             10 x K1 write 01 [01 02 00*2] -> ok\n11 x K1 read -> ok [01 AA 00*2]\n12 x K1 read -> kosong x3\n\
             20 x K1 write 01 [01 02 00*2] -> ok\n21 x K1 read -> ok [01 BB 00*2]\n22 == a: ok ==\n\
             30 x K1 set_feature 03 [03 01 00] -> ok\n31 x K1 get_feature 03 -> ok [03 01 07]\n32 x K1 get_feature 03 -> ok [03 02 07] x2\n\
             40 x K1 write 01 [01 09][disembunyikan, 2 byte] -> ok\n41 x K1 read -> ok [01 CC 00*2]\n\
             50 x K1 write 01 [01 07 00*2] -> GAGAL: menulis ke device gagal (kode 31)\n",
            rec::HEAD
        );
        let r = play(&text);
        assert_eq!(hid::present_ids(), [(0x1234, 0x5678)]);
        let cols = hid::collections(0x1234, 0x5678);
        assert_eq!((hid::interface_of(&cols[0].0), hid::interface_of(&cols[1].0), cols[0].1.feature_len), (Some(2), None, 3));
        assert_eq!(hid::Device::open(&cols[1].0).err().unwrap(), "membuka device gagal (kode 5)");
        let mut d = hid::Device::open(&cols[0].0).unwrap();
        let mut buf = [0u8; 64];
        for want in [0xAA, 0xBB, 0xBB] {
            d.write_report(1, &[2]).unwrap();
            assert_eq!((d.read_timeout(&mut buf, 1), buf[1]), (Ok(4), want));
            assert_eq!(d.read_timeout(&mut buf, 1), Ok(0));
        }
        d.set_feature(3, &[1]).unwrap();
        assert_eq!([1, 2, 3, 4].map(|_| d.get_feature(3).unwrap()[1]), [1, 2, 2, 2]);
        assert_eq!(d.write_report(1, &[7]).unwrap_err(), "menulis ke device gagal (kode 31)");
        assert_eq!(r.unknown(), [""; 0]);
        // hidden, and never seen
        for x in [9, 5] {
            d.write_report(1, &[x, 1, 1]).unwrap();
            assert_eq!(d.read_timeout(&mut buf, 1), Ok(0));
        }
        assert!(d.get_feature(3).is_err(), "it would be the answer to another request");
        assert_eq!(r.unknown(), ["K1 write 01 09 01 01", "K1 write 01 05 01 01", "K1 get_feature 03"]);
        drop(r);
        assert!(!on());
    }
}
