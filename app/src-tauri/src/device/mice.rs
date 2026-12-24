//! More than one mouse connected: which ones there are, and which one Wispmouse works with.
//!
//! One mouse is open at a time, as before. The other devices are looked at once with a second set of drivers (`scout`:
//! connect and one full read, what opening them would do anyway), so the window can list them by name. Then every device of
//! another mouse is hidden from the drivers (`hid::see`), so the open driver cannot wander off to it, whatever its brand:
//! no driver knows about any of this. With a single device plugged in nothing here runs.
//!
//! A mouse can be two devices, its cable and its receiver. `groups` puts those together.

use super::*;
use crate::hid::{self, See};
use serde::Deserialize;

/// How long after a plug change (or the start) the others are looked at: the mouse in use goes first.
const SURVEY_AFTER: Duration = Duration::from_millis(2500);
/// How old a look at one of the others may be, (when it answered, when it was silent). A silent mouse can take seconds.
type Fresh = (Duration, Duration);
const PLUGGED: Fresh = (Duration::MAX, Duration::from_secs(10));
/// `Cmd::FindMice`
pub(super) const OPENED: Fresh = (Duration::from_secs(60), Duration::from_secs(10));
pub(super) const SEEN: Fresh = (Duration::from_secs(60), Duration::from_secs(60));

/// One line of the list in the window. `State.mice` is empty while there is nothing to choose.
#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Mouse {
    pub id: String,
    /// Caps id.
    pub driver: &'static str,
    pub name: String,
    pub mode: Option<String>,
    pub battery: Option<u8>,
    /// It answered when it was looked at last.
    pub answers: bool,
    pub active: bool,
}

/// The mouse the user picked, kept in prefs. `id` is that of its receiver or cable in that USB port; elsewhere the mouse is
/// known by driver and name.
#[derive(Serialize, Deserialize, Clone, Debug, Default, PartialEq)]
#[serde(default)]
pub struct Choice {
    pub id: String,
    pub driver: String,
    pub name: String,
}

impl State {
    /// The mouse in use, when there is more than one.
    pub fn choice(&self) -> Option<Choice> {
        self.mice.iter().find(|m| m.active).map(|m| Choice { id: m.id.clone(), driver: m.driver.into(), name: m.name.clone() })
    }
}

#[derive(Clone, Debug)]
pub(super) struct Found {
    /// The driver's type: a silent mouse may not have told yet which of its models it is.
    kind: &'static str,
    caps: &'static Caps,
    name: String,
    mode: Option<String>,
    battery: Option<u8>,
    answers: bool,
}

impl Found {
    /// What `d` has open, with what it put in `st`.
    fn of(d: &dyn Driver, st: &State) -> Found {
        Found { kind: d.type_name(), caps: d.caps(), name: st.model_name().to_string(), mode: st.mode.clone(), battery: st.battery.as_ref().and_then(|b| b.percent), answers: st.responding }
    }
    fn same_mouse(&self, o: &Found) -> bool {
        self.caps.id == o.caps.id && self.name == o.name
    }
    /// It did not say its name (yet).
    fn nameless(&self) -> bool {
        self.name == self.caps.name
    }
}

/// One receiver, cable or Bluetooth mouse (`hid::unit_of`) that some driver may have a mouse on.
#[derive(Clone, Debug)]
pub(super) struct Unit {
    unit: String,
    ids: (u16, u16),
    found: Option<Found>,
    looked: Option<Instant>,
}

/// The unit's name outside this program part: it may hold a serial number (FNV-1a, the same in every version).
fn tag(unit: &str) -> String {
    format!("{:016x}", unit.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3)))
}

/// The devices as mice: indices into `units`. `mine` = those of the open mouse, always one mouse.
fn groups(units: &[Unit], mine: &[String]) -> Vec<Vec<usize>> {
    let own: Vec<usize> = (0..units.len()).filter(|&i| mine.contains(&units[i].unit) && units[i].found.is_some()).collect();
    let rest = |answers: bool| (0..units.len()).filter(move |i| units[*i].found.as_ref().is_some_and(|f| f.answers == answers)).filter(|i| !own.contains(i)).collect::<Vec<_>>();
    let found = |i: usize| units[i].found.as_ref().unwrap();
    // two devices with one id are two receivers of the same model: two mice
    let other_ids = |g: &[usize], i: usize| g.iter().all(|&j| units[j].ids != units[i].ids);
    let (awake, silent) = (rest(true), rest(false));
    let mut out: Vec<Vec<usize>> = if own.is_empty() { vec![] } else { vec![own] };
    for i in awake {
        let f = found(i);
        let mate = |g: &Vec<usize>| {
            // the open mouse went silent on its receiver: this may be its cable
            let moved = g.iter().all(|&j| !found(j).answers && found(j).kind == f.kind && found(j).nameless());
            other_ids(g, i) && (moved || g.iter().any(|&j| found(j).same_mouse(f)))
        };
        match out.iter().position(mate) {
            Some(k) => out[k].push(i),
            None => out.push(vec![i]),
        }
    }
    for i in silent {
        let kin: Vec<usize> = (0..out.len()).filter(|&k| out[k].iter().any(|&j| found(j).kind == found(i).kind)).collect();
        match kin[..] {
            [] => out.push(vec![i]),
            // most likely the receiver of a mouse that is on its cable now
            [k] if other_ids(&out[k], i) => out[k].push(i),
            // cannot be told: not a mouse of its own until it answers
            _ => {}
        }
    }
    out.sort_by_key(|g| g.iter().min().copied());
    out
}

impl Worker {
    /// A device with this id may be a mouse some driver opens.
    pub(super) fn ours(&self, id: &(u16, u16)) -> bool {
        driver::listed_ids().contains(id) || self.drivers.iter().any(|d| plugged(d.caps(), &[*id]) || family_present(d.family(), &[*id]))
    }

    /// Opens a mouse on one of these paths: the one that was open or picked when it is there, else the first.
    pub(super) fn connect_from(&mut self, paths: &[String]) -> bool {
        let r = self.open_from(paths);
        if r && !self.units.is_empty() {
            self.sort_mice();
        }
        r
    }

    fn open_from(&mut self, paths: &[String]) -> bool {
        if self.units.is_empty() && self.settle.is_none() {
            // nothing looked at yet (the app has just started): try the device the picked mouse was on last time. Not after
            // a plug change: the mouse may have left that device for the one that came in.
            let unit = self.choice.as_ref().and_then(|c| paths.iter().map(|p| hid::unit_of(p)).find(|u| tag(u) == c.id));
            hid::see(unit.map_or(See::All, |u| See::Only(vec![u])));
        }
        if self.connect_with(&hid::ids_of(paths)) {
            return true;
        }
        let before = hid::see(See::All);
        if before == See::All {
            return false;
        }
        if !self.units.is_empty() && self.picked().is_some() {
            // it is plugged in, so no other mouse takes its place
            hid::see(before);
            return false;
        }
        self.connect_with(&hid::ids_of(paths))
    }

    fn mine(&self) -> Vec<String> {
        if self.active.is_some() { hid::units_in_use() } else { vec![] }
    }

    fn awake(&self, g: &[usize]) -> bool {
        g.iter().any(|&i| self.units[i].found.as_ref().is_some_and(|f| f.answers))
    }

    fn is_choice(&self, c: &Choice, g: &[usize]) -> bool {
        g.iter().any(|&i| tag(&self.units[i].unit) == c.id)
    }

    /// The devices of the mouse the user picked.
    fn picked(&self) -> Option<Vec<usize>> {
        let c = self.choice.as_ref()?;
        let all = groups(&self.units, &self.mine());
        let named = |g: &&Vec<usize>| g.iter().any(|&i| self.units[i].found.as_ref().is_some_and(|f| f.caps.id == c.driver && f.name == c.name));
        all.iter().find(|g| self.is_choice(c, g)).or_else(|| all.iter().find(named)).cloned()
    }

    /// Something was plugged in or out.
    pub(super) fn mice_changed(&mut self, now: Instant) {
        let here: Vec<String> = self.paths.iter().flatten().filter(|_| !self.units.is_empty()).map(|p| hid::unit_of(p)).collect();
        self.units.retain(|u| here.contains(&u.unit));
        self.sort_mice();
        self.survey_at = Some(now + SURVEY_AFTER);
    }

    pub(super) fn survey_tick(&mut self, now: Instant) {
        // while a cable or receiver has just moved, the mouse in use comes first
        if self.survey_at.is_some_and(|t| now >= t) && (self.settle.is_none() || (self.active.is_some() && self.state().responding)) {
            self.survey_at = None;
            self.survey(now, PLUGGED);
        }
    }

    /// After the time in which a mouse finds its receiver again: those that were silent get another look.
    pub(super) fn settled(&mut self, now: Instant) {
        self.settle = None;
        if self.units.iter().any(|u| u.found.as_ref().is_some_and(|f| !f.answers)) {
            self.survey_at = Some(now);
        }
    }

    /// Finds out which mice are connected.
    pub(super) fn survey(&mut self, now: Instant, fresh: Fresh) {
        let mut units: Vec<Unit> = Vec::new();
        for p in self.paths.iter().flatten() {
            let Some(ids) = hid::path_ids(p).filter(|id| self.ours(id) && !never_opened(*id)) else { continue };
            let unit = hid::unit_of(p);
            if units.iter().all(|u| u.unit != unit) {
                let known = self.units.iter().find(|u| u.unit == unit).cloned();
                units.push(known.unwrap_or(Unit { unit, ids, found: None, looked: None }));
            }
        }
        if units.len() < 2 {
            units.clear();
        }
        self.units = units;
        let mine = self.mine();
        let open = self.active.map(|i| Found::of(&*self.drivers[i], &self.state()));
        for i in 0..self.units.len() {
            let u = &self.units[i];
            let found = if mine.contains(&u.unit) {
                open.clone()
            } else {
                let silent = u.found.as_ref().is_some_and(|f| !f.answers);
                if u.looked.is_some_and(|t| now.saturating_duration_since(t) < if silent { fresh.1 } else { fresh.0 }) {
                    continue;
                }
                match (self.scout(&u.unit), &u.found) {
                    // asleep now: what it said about itself still holds
                    (Some(new), Some(old)) if !new.answers => Some(Found { answers: false, ..old.clone() }),
                    (new, _) => new,
                }
            };
            self.units[i].found = found;
            self.units[i].looked = Some(now);
        }
        self.sort_mice();
        // the picked mouse was plugged in again or woke up, also when it is silent where it is open but answers on its other
        // device. Nothing picked: one that answers instead of a silent one.
        let silent = !self.state().responding;
        let to = self.picked().or_else(|| groups(&self.units, &mine).into_iter().find(|g| silent && self.awake(g)));
        if let Some(g) = to.filter(|g| self.awake(g) && (silent || !g.iter().any(|&i| mine.contains(&self.units[i].unit)))) {
            self.switch(g);
        }
    }

    /// Who is on this device. A second set of drivers opens and reads it; the mouse in use stays as it is.
    fn scout(&self, unit: &str) -> Option<Found> {
        rec::mark("lihat mouse lain yang nyambung");
        hid::apart(See::Only(vec![unit.to_string()]), || {
            let cx = Ctx { shared: Default::default(), on_event: Box::new(|_, _| {}) };
            let mut w = Worker::new(mpsc::channel().1, cx, (self.make)(), Default::default());
            w.apps = self.apps.clone();
            let ids = hid::ids_of(&hid::all_paths());
            if w.connect_with(&ids) {
                w.with(|d, cx| d.read_all(cx));
                let i = w.active?;
                let found = Found::of(&*w.drivers[i], &w.state());
                w.release();
                return Some(found);
            }
            // a mouse that is asleep, but only on an id that is known to be one of this driver's mice
            let round = w.round.lock().unwrap().take()?;
            let id = round.iter().find(|t| t.result == Tried::Failed)?.driver;
            let d = w.drivers.iter().find(|d| d.caps().id == id && plugged(d.caps(), &ids) && !UNFILTERED.contains(&id))?;
            Some(Found { kind: d.type_name(), caps: d.caps(), name: d.caps().name.into(), mode: None, battery: None, answers: false })
        })
    }

    /// Puts the devices together as mice, hides the other mice from the drivers, and tells the window.
    pub(super) fn sort_mice(&mut self) {
        let mine = self.mine();
        let all = groups(&self.units, &mine);
        let own = all.iter().position(|g| g.iter().any(|&i| mine.contains(&self.units[i].unit)));
        let picked = self.picked();
        let now = own.or_else(|| all.iter().position(|g| Some(g) == picked.as_ref()));
        hid::see(now.map_or(See::All, |k| self.hide_from(&all, &all[k])));
        let mice: Vec<Mouse> = all
            .iter()
            .enumerate()
            .filter_map(|(k, g)| {
                let of = |answers: bool| g.iter().filter_map(|&i| self.units[i].found.as_ref()).find(|f| f.answers == answers);
                let f = of(true).or(of(false))?;
                // a silent receiver that may belong to a keyboard is no mouse yet
                let sure = f.answers || Some(k) == now || g.iter().any(|&i| plugged(f.caps, &[self.units[i].ids]) && !UNFILTERED.contains(&f.caps.id));
                sure.then(|| Mouse { id: tag(&self.units[g[0]].unit), driver: f.caps.id, name: f.name.clone(), mode: f.mode.clone(), battery: f.battery, answers: f.answers, active: Some(k) == now })
            })
            .collect();
        let mice = if mice.len() < 2 { vec![] } else { mice };
        if self.state().mice != mice {
            self.cx.update(|s| s.mice = mice);
        }
    }

    /// What drivers may see while the mouse `g` is in use: not the other mice, nor a second receiver of its own model.
    fn hide_from(&self, all: &[Vec<usize>], g: &[usize]) -> See {
        let other = |i: usize| all.iter().any(|o| o != g && o.contains(&i));
        let twin = |i: usize| self.units[i].found.is_some() && g.iter().any(|&j| self.units[j].ids == self.units[i].ids);
        let hidden: Vec<String> = (0..self.units.len()).filter(|i| !g.contains(i) && (other(*i) || twin(*i))).map(|i| self.units[i].unit.clone()).collect();
        if hidden.is_empty() { See::All } else { See::Not(hidden) }
    }

    /// The user picked this one in the window.
    pub(super) fn use_mouse(&mut self, id: &str) -> Result<(), String> {
        let mine = self.mine();
        let all = groups(&self.units, &mine);
        let Some(g) = all.into_iter().find(|g| g.iter().any(|&i| tag(&self.units[i].unit) == id)) else {
            return Err("Mouse itu sudah tidak terhubung.".into());
        };
        let name = g.iter().find_map(|&i| self.units[i].found.as_ref()).map_or(String::new(), |f| f.name.clone());
        let driver = g.iter().find_map(|&i| self.units[i].found.as_ref()).map_or("", |f| f.caps.id).to_string();
        self.choice = Some(Choice { id: id.into(), driver, name });
        if !g.iter().any(|&i| mine.contains(&self.units[i].unit)) {
            self.switch(g);
        }
        Ok(())
    }

    /// Lets the open mouse go and opens this one. The window hears of it once, when it is read.
    fn switch(&mut self, g: Vec<usize>) {
        let all = groups(&self.units, &self.mine());
        let caps = g.iter().find_map(|&i| self.units[i].found.as_ref()).map(|f| f.caps.clone());
        let see = self.hide_from(&all, &g);
        let awake: Vec<String> = g.iter().filter(|&&i| self.awake(&[i])).map(|&i| self.units[i].unit.clone()).collect();
        let paths = hid::all_paths();
        Ctx::quietly(|| {
            self.release();
            self.forget_waits();
            (self.quick, self.settle, self.scan_error) = (false, None, None);
            // nothing of the other mouse stays: two mice can have one driver
            self.cx.update(|s| *s = State { mice: std::mem::take(&mut s.mice), switches: s.switches + 1, caps, ..Default::default() });
            // where it answers, not on a receiver it has left
            hid::see(if awake.is_empty() { see.clone() } else { See::Only(awake.clone()) });
            let mut open = self.connect_from(&paths);
            if !open && !awake.is_empty() {
                hid::see(see);
                open = self.connect_from(&paths);
            }
            if open {
                self.with(|d, cx| d.read_all(cx));
            }
            let mine = self.mine();
            if let Some(f) = self.active.map(|i| Found::of(&*self.drivers[i], &self.state())) {
                for u in self.units.iter_mut().filter(|u| mine.contains(&u.unit)) {
                    u.found = Some(f.clone());
                }
            }
            self.sort_mice();
        });
        self.cx.emit(Event::Switched);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replay::{made, Replay};
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;

    type Ids = &'static [(u16, u16)];

    /// Opens the first of its devices whose mouse answers, else the first, and prefers its cable (the first id) when that
    /// comes in: what the real drivers do.
    struct Plain {
        caps: &'static Caps,
        dev: Option<(usize, hid::Device)>,
        seen: usize,
    }

    impl Plain {
        fn ids(&self) -> Ids {
            self.caps.usb_ids
        }
        fn here(&self) -> Vec<(usize, String)> {
            let ids = self.ids().iter().enumerate();
            ids.flat_map(|(k, &(v, p))| hid::collections(v, p).into_iter().filter(|(_, c)| c.page == 0xFF01).map(move |(path, _)| (k, path))).collect()
        }
        /// (name, DPI, battery)
        fn ask(d: &mut hid::Device) -> Option<(u8, u16, u8)> {
            d.write(&[0, 1]).ok()?;
            let mut b = [0u8; 65];
            (d.read_timeout(&mut b, 5).ok()? > 0).then(|| (b[1], u16::from_le_bytes([b[2], b[3]]), b[4]))
        }
    }

    impl Driver for Plain {
        fn caps(&self) -> &'static Caps {
            self.caps
        }
        fn type_name(&self) -> &'static str {
            self.caps.id
        }
        fn connect(&mut self, cx: &Ctx) -> Connect {
            let here = self.here();
            self.seen = here.len();
            let mut first = None;
            for (k, path) in here {
                let mut d = hid::Device::open(&path).unwrap();
                let awake = Self::ask(&mut d).is_some();
                if awake || first.is_none() {
                    first = Some((k, d));
                }
                if awake {
                    break;
                }
            }
            let Some((k, d)) = first else { return Connect::Absent };
            self.dev = Some((k, d));
            cx.update(|s| (s.connected, s.responding, s.mode) = (true, true, Some(if k == 0 { "Kabel USB" } else { "2.4 GHz" }.into())));
            Connect::Ok
        }
        fn is_open(&self) -> bool {
            self.dev.is_some()
        }
        fn release(&mut self) {
            self.dev = None;
        }
        fn plug_changed(&mut self) -> bool {
            self.here().len() != self.seen
        }
        fn read_all(&mut self, cx: &Ctx) {
            let r = self.dev.as_mut().and_then(|(_, d)| Self::ask(d));
            cx.update(|s| {
                s.responding = r.is_some();
                if let Some((name, dpi, level)) = r {
                    let mut set = crate::protocol::DEFAULT_SETTINGS;
                    set.dpi[0] = dpi;
                    s.settings = Some(set);
                    s.battery = Some(Battery { percent: Some(level), ..Battery::now() });
                    s.firmware = Some(Firmware { name: String::new(), receiver: String::new(), mouse: String::new(), model: format!("Mouse {}", name as char), max_dpi: 0 });
                }
            });
        }
        fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
            self.dev.as_mut().and_then(|(_, d)| Self::ask(d)).map(|(_, _, level)| Battery { percent: Some(level), ..Battery::now() })
        }
        fn pump(&mut self, _cx: &Ctx) {}
        fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
            let (_, d) = self.dev.as_mut().unwrap();
            d.write(&[0, 2, new.dpi[0] as u8, (new.dpi[0] >> 8) as u8]).map(|_| cx.update(|s| s.settings = Some(new)))
        }
    }

    fn two_brands() -> Vec<Box<dyn Driver>> {
        [&driver::spirit::CAPS, &driver::inno::CAPS].into_iter().map(|caps| Box::new(Plain { caps, dev: None, seen: 0 }) as Box<dyn Driver>).collect()
    }

    /// Name, DPI, awake, times asked.
    type Sim = Rc<RefCell<(u8, u16, bool, usize)>>;

    fn sim(name: char, dpi: u16) -> Sim {
        Rc::new(RefCell::new((name as u8, dpi, true, 0)))
    }

    fn plug(ids: (u16, u16), m: &Sim) -> Replay {
        plug_while(ids, m, &Rc::new(Cell::new(true)))
    }

    /// `m` on the device `ids` while `here` (a mouse on its cable leaves its receiver).
    fn plug_while(ids: (u16, u16), m: &Sim, here: &Rc<Cell<bool>>) -> Replay {
        let (m, here) = (m.clone(), here.clone());
        let c = hid::Collection { page: 0xFF01, usage: 0x10, in_len: 65, out_len: 65, feature_len: 0 };
        made(ids.0, ids.1, &[c], move |_, b| {
            if !here.get() {
                return vec![];
            }
            let mut m = m.borrow_mut();
            m.3 += 1;
            if b[1] == 2 {
                m.1 = u16::from_le_bytes([b[2], b[3]]);
                return vec![];
            }
            if m.2 { vec![vec![0, m.0, m.1 as u8, (m.1 >> 8) as u8, 77]] } else { vec![] }
        })
    }

    fn bench(make: fn() -> Vec<Box<dyn Driver>>) -> Bench {
        let mut b = Bench::new();
        b.0.drivers = make();
        b.0.make = make;
        b
    }

    fn dpi(b: &Bench) -> Option<u16> {
        b.state().settings.map(|s| s.dpi[0])
    }

    /// "Mouse A*", "Mouse B?": the star is the mouse in use, the question mark one that does not answer.
    fn list(b: &Bench) -> Vec<String> {
        b.state().mice.iter().map(|m| format!("{}{}{}", m.name, if m.answers { "" } else { "?" }, if m.active { "*" } else { "" })).collect()
    }

    fn pick(b: &mut Bench, at: usize) -> Result<State, String> {
        let id = b.state().mice[at].id.clone();
        b.command(|r| Cmd::UseMouse(id, r))
    }

    const SPIRIT: Ids = driver::spirit::CAPS.usb_ids;
    const INNO: Ids = driver::inno::CAPS.usb_ids;

    #[test]
    fn the_picked_mouse_stays_and_comes_back() {
        let (a, i) = (sim('A', 800), sim('B', 1600));
        let _a = plug(SPIRIT[1], &a);
        let second = plug(INNO[1], &i);
        let mut b = bench(two_brands);
        b.wait(5);
        assert_eq!((dpi(&b), list(&b)), (Some(800), vec!["Mouse A*".to_string(), "Mouse B".into()]));
        assert_eq!(b.state().mice[1].battery, Some(77));

        let st = pick(&mut b, 1).unwrap();
        assert_eq!((st.settings.as_ref().unwrap().dpi[0], st.model_name(), list(&b)), (1600, "Mouse B", vec!["Mouse A".to_string(), "Mouse B*".into()]));
        // a write goes to that mouse only
        let mut set = b.state().settings.unwrap();
        set.dpi[0] = 2400;
        b.command(|r| Cmd::ApplySettings(set, None, r)).unwrap();
        assert_eq!((a.borrow().1, i.borrow().1), (800, 2400));

        // asleep: the other one never takes its place, and nobody asks it anything
        b.wait(100); // its battery was read once: only then silence means asleep
        i.borrow_mut().2 = false;
        let asked = a.borrow().3;
        b.wait(200);
        assert_eq!((b.state().responding, b.state().model_name().to_string(), a.borrow().3), (false, "Mouse B".into(), asked));
        i.borrow_mut().2 = true;
        b.wait(25);
        assert_eq!((dpi(&b), b.state().responding), (Some(2400), true));

        // pulled out: the other one, and nothing to choose
        drop(second);
        b.wait(5);
        assert_eq!((dpi(&b), list(&b).len()), (Some(800), 0));
        // plugged in again: the picked one is back
        let _second = plug(INNO[1], &i);
        b.wait(15);
        assert_eq!((dpi(&b), list(&b)), (Some(2400), vec!["Mouse A".to_string(), "Mouse B*".into()]));
        assert_eq!(pick(&mut b, 0).unwrap().settings.unwrap().dpi[0], 800);
        assert_eq!(b.command(|r| Cmd::UseMouse("x".into(), r)).unwrap_err(), "Mouse itu sudah tidak terhubung.");
    }

    /// Two receivers of one model, so one driver and one USB id for both.
    #[test]
    fn two_of_the_same_model() {
        let (x, y) = (sim('A', 800), sim('A', 1600));
        let _x = plug(SPIRIT[1], &x);
        let _y = plug(SPIRIT[1], &y);
        let mut b = bench(two_brands);
        b.wait(5);
        assert_eq!((dpi(&b), list(&b)), (Some(800), vec!["Mouse A*".to_string(), "Mouse A".into()]));
        pick(&mut b, 1).unwrap();
        assert_eq!((dpi(&b), list(&b)), (Some(1600), vec!["Mouse A".to_string(), "Mouse A*".into()]));
        y.borrow_mut().2 = false;
        b.wait(200);
        y.borrow_mut().2 = true;
        b.wait(25);
        assert_eq!(dpi(&b), Some(1600));
    }

    /// The mouse in use goes on its cable while another mouse is connected: still two mice, not three, and it is followed.
    #[test]
    fn a_cable_is_not_another_mouse() {
        let (a, i, gone) = (sim('A', 800), sim('B', 1600), sim('A', 0));
        gone.borrow_mut().2 = false;
        let receiver = plug(SPIRIT[1], &a);
        let _other = plug(INNO[1], &i);
        let mut b = bench(two_brands);
        b.wait(5);
        pick(&mut b, 0).unwrap();
        // its receiver stays in, but the mouse is not on it any more
        drop(receiver);
        let _receiver = plug(SPIRIT[1], &gone);
        let cable = plug(SPIRIT[0], &a);
        b.wait(20);
        assert_eq!((dpi(&b), b.state().mode.as_deref(), list(&b).len()), (Some(800), Some("Kabel USB"), 2), "{:?}", list(&b));
        drop(cable);
        b.wait(5);
        assert_eq!(b.state().model_name(), "Mouse A", "asleep on its receiver, still the picked one");
        gone.replace((b'A', 900, true, 0));
        b.wait(30);
        assert_eq!((dpi(&b), b.state().mode.as_deref(), list(&b).len()), (Some(900), Some("2.4 GHz"), 2), "{:?}", list(&b));
    }

    /// One mouse with its cable and receiver both plugged in is one mouse; a single device is never looked at twice.
    #[test]
    fn one_mouse_has_nothing_to_choose() {
        let a = sim('A', 800);
        let _receiver = plug(SPIRIT[1], &a);
        let mut b = bench(two_brands);
        b.0.make = || panic!("a single device needs no second look");
        b.wait(20);
        assert_eq!((dpi(&b), list(&b).len()), (Some(800), 0));
        b.0.make = two_brands;
        let _cable = plug(SPIRIT[0], &a);
        b.wait(20);
        assert_eq!((dpi(&b), list(&b).len()), (Some(800), 0));
    }

    #[test]
    fn the_picked_mouse_is_opened_first_at_the_start() {
        let (a, i) = (sim('A', 800), sim('B', 1600));
        let _a = plug(SPIRIT[1], &a);
        let _b = plug(INNO[1], &i);
        let mut b = bench(two_brands);
        b.wait(5);
        pick(&mut b, 1).unwrap();
        let choice = b.state().choice().unwrap();
        assert_eq!((choice.driver.as_str(), choice.name.as_str()), ("inno-x1", "Mouse B"));
        // the app starts again
        drop(b);
        let mut b = bench(two_brands);
        b.0.choice = Some(choice.clone());
        let asked = a.borrow().3;
        b.wait(1);
        assert_eq!((dpi(&b), a.borrow().3), (Some(1600), asked));
        b.wait(5);
        assert_eq!((dpi(&b), list(&b)), (Some(1600), vec!["Mouse A".to_string(), "Mouse B*".into()]));
        // in another USB port it has another id: found by its name
        drop(b);
        let mut b = bench(two_brands);
        b.0.choice = Some(Choice { id: "elsewhere".into(), ..choice });
        b.wait(6);
        assert_eq!(dpi(&b), Some(1600));
    }

    /// The picked mouse is the only one and changes to its cable: as quick as without a choice, also when the app starts then.
    #[test]
    fn a_picked_mouse_is_found_on_its_cable() {
        let (a, here) = (sim('A', 800), Rc::new(Cell::new(true)));
        let _receiver = plug_while(SPIRIT[1], &a, &here);
        let id = tag(&hid::unit_of(&hid::all_paths()[0]));
        let start = || {
            let mut b = bench(two_brands);
            b.0.choice = Some(Choice { id: id.clone(), driver: "spirit".into(), name: "Mouse A".into() });
            b
        };
        let mut b = start();
        b.wait(30);
        assert_eq!((dpi(&b), b.state().mode.as_deref()), (Some(800), Some("2.4 GHz")));
        here.set(false);
        let _cable = plug(SPIRIT[0], &a);
        b.wait(4);
        assert_eq!((dpi(&b), b.state().mode.as_deref(), list(&b).len()), (Some(800), Some("Kabel USB"), 0));
        drop(b);
        let mut b = start();
        b.wait(5);
        assert_eq!((dpi(&b), b.state().mode.as_deref(), list(&b).len()), (Some(800), Some("Kabel USB"), 0));
    }

    /// A mouse that was asleep when it was looked at shows up once it answers and the window asks.
    #[test]
    fn a_sleeping_mouse_is_found_later() {
        let (a, i) = (sim('A', 800), sim('B', 1600));
        i.borrow_mut().2 = false;
        let _a = plug(SPIRIT[1], &a);
        let _b = plug(INNO[1], &i);
        let mut b = bench(two_brands);
        b.wait(5);
        assert_eq!(list(&b), ["Mouse A*".to_string(), format!("{}?", driver::inno::CAPS.name)]);
        i.borrow_mut().2 = true;
        b.0.survey(Instant::now() + Duration::from_secs(20), SEEN);
        assert!(!b.state().mice[1].answers, "the window coming to the front does not wait for a silent mouse each time");
        b.0.survey(Instant::now() + Duration::from_secs(20), OPENED);
        assert_eq!((dpi(&b), list(&b)), (Some(800), vec!["Mouse A*".to_string(), "Mouse B".into()]));
    }

    /// Nothing was picked, and the mouse that was opened first is off: the one that answers is used. A picked one stays.
    #[test]
    fn a_silent_mouse_gives_way_unless_it_was_picked() {
        let (a, i) = (sim('A', 800), sim('B', 1600));
        a.borrow_mut().2 = false;
        let _a = plug(SPIRIT[1], &a);
        let _b = plug(INNO[1], &i);
        let mut b = bench(two_brands);
        b.wait(5);
        assert_eq!((dpi(&b), list(&b)), (Some(1600), vec![format!("{}?", driver::spirit::CAPS.name), "Mouse B*".to_string()]));
        pick(&mut b, 0).unwrap();
        b.wait(60);
        let st = b.state();
        assert_eq!((st.caps.as_ref().unwrap().id, st.responding, st.switches), ("spirit", false, 2));
        a.borrow_mut().2 = true;
        b.wait(25);
        assert_eq!(dpi(&b), Some(800));
    }

    /// The user's own mice: DPI stage 1 of the second one 50 higher and back, the first one stays as it is.
    #[test]
    #[ignore]
    fn live_write() {
        let mut b = Bench::new();
        b.wait(5);
        let awake = |b: &Bench| b.state().mice.iter().filter(|m| m.answers).count();
        let start = Instant::now();
        while awake(&b) < 2 && start.elapsed().as_secs() < 420 {
            std::thread::sleep(Duration::from_millis(700));
            b.0.survey(Instant::now(), (Duration::ZERO, Duration::ZERO));
        }
        assert_eq!(awake(&b), 2);
        pick(&mut b, 0).unwrap();
        let first = b.state().settings.unwrap();
        pick(&mut b, 1).unwrap();
        let was = b.state().settings.unwrap();
        println!("{} {:?}", b.state().model_name(), was.dpi);
        let mut new = was.clone();
        new.dpi[0] += 50;
        let stage = |b: &Bench, what: &str| println!("{what}: stage {:?} dpi {:?} error {:?}", b.state().settings.as_ref().map(|s| s.active_stage), b.state().settings.as_ref().map(|s| s.dpi[0]), b.state().error);
        stage(&b, "before");
        let wrote = b.command(|r| Cmd::ApplySettings(new.clone(), None, r)).map(|_| ());
        stage(&b, "written");
        let seen = b.command(Cmd::Refresh).ok().and_then(|s| s.settings);
        stage(&b, "read again");
        pick(&mut b, 0).unwrap();
        let other = b.command(Cmd::Refresh).unwrap().settings.unwrap();
        pick(&mut b, 1).unwrap();
        stage(&b, "picked again");
        let back = b.command(|r| Cmd::ApplySettings(was.clone(), None, r)).map(|_| ());
        let end = b.command(Cmd::Refresh).ok().and_then(|s| s.settings);
        println!("wrote {wrote:?} {:?}, back {back:?} {:?}", seen.as_ref().map(|s| s.dpi), end.as_ref().map(|s| s.dpi));
        assert_eq!((seen, other, end), (Some(new), first, Some(was)));
    }

    /// The user's own mice, read only: `cargo test live_mice -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_mice() {
        let mut b = Bench::new();
        let t = Instant::now();
        b.wait(5);
        let show = |b: &Bench, what: &str| {
            let st = b.state();
            println!("{what}: {} {:?} answers {} battery {:?} dpi {:?} error {:?}", st.model_name(), st.mode, st.responding, st.battery.as_ref().and_then(|b| b.percent), st.settings.as_ref().map(|s| s.dpi), st.error);
            for m in &st.mice {
                println!("   {} {} {:?} {:?} answers {} active {}", m.driver, m.name, m.mode, m.battery, m.answers, m.active);
            }
        };
        show(&b, &format!("start, {} ms", t.elapsed().as_millis()));
        for k in 0..b.state().mice.len() {
            let t = Instant::now();
            let r = pick(&mut b, k).map(|_| ());
            show(&b, &format!("pick {k} {r:?}, {} ms", t.elapsed().as_millis()));
        }
    }
}
