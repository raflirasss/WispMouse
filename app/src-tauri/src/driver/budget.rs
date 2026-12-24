// Wispmouse's own shared engine for the budget-mouse drivers; the protocols it carries are ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253, see the per-protocol files.
//! Shared engine for the simple budget-mouse protocols ported from OpenMouse (Holtek, SinoWealth, XCTECH, Dareu, ...):
//! one HID config collection, a read-only identify request first, settings read whole, every write checked against the
//! protocol's whitelist, read back, and rolled back when the mouse shows something else.
//!
//! A protocol file gives a [`Spec`] (ids, usage page, caps, whitelist) and implements [`Proto`] (identify, read, write).
//! [`Engine`] is the [`Driver`] around it: plug check, opening, family ids (`Driver::family`), read-back and rollback.

use std::time::Duration;

use super::{check_settings, Caps, Connect, Ctx, Driver, Limits, Onboard};
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings};

/// One report sent to the mouse.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Xfer {
    /// Feature report: id, then data (without the id).
    Feature(u8, Vec<u8>),
    /// Output report: id, then data (without the id).
    Output(u8, Vec<u8>),
}

impl Xfer {
    pub fn data(&self) -> &[u8] {
        match self {
            Xfer::Feature(_, d) | Xfer::Output(_, d) => d,
        }
    }
    #[cfg(test)]
    pub fn id(&self) -> u8 {
        match self {
            Xfer::Feature(i, _) | Xfer::Output(i, _) => *i,
        }
    }
}

/// The open config collection, as a protocol sees it. Every `send` passes the protocol's whitelist first.
pub trait Link {
    fn send(&mut self, x: &Xfer) -> Result<(), String>;
    /// Feature report `id` as the mouse returns it, id byte first.
    fn get_feature(&mut self, id: u8) -> Result<Vec<u8>, String>;
    /// One input report (id byte first), or None when nothing came within `ms`.
    fn read(&mut self, ms: u64) -> Result<Option<Vec<u8>>, String>;
    /// Drops input reports already queued (stale answers).
    fn drain(&mut self) -> Result<(), String> {
        while self.read(0)?.is_some() {}
        Ok(())
    }
}

/// Waits up to `ms` for an input report that `want` accepts; others are dropped.
pub fn wait_for(l: &mut dyn Link, ms: u64, want: impl Fn(&[u8]) -> bool) -> Result<Vec<u8>, String> {
    let end = std::time::Instant::now() + Duration::from_millis(ms);
    while let Some(left) = end.checked_duration_since(std::time::Instant::now()) {
        match l.read(left.as_millis() as u64)? {
            Some(r) if want(&r) => return Ok(r),
            Some(_) => {}
            None => break,
        }
    }
    Err("mouse tidak menjawab".into())
}

/// Pause between writes; the tests run without it.
pub fn gap(ms: u64) {
    #[cfg(not(test))]
    std::thread::sleep(Duration::from_millis(ms));
    #[cfg(test)]
    let _ = ms;
}

/// What a protocol owns: ids, its config collection, caps and whitelist.
pub struct Spec {
    /// Shown in errors, e.g. "Redragon".
    pub brand: &'static str,
    /// Config collection: (vendor id, usage page, usage or None = any).
    pub pages: &'static [(u16, u16, Option<u16>)],
    /// Caps while no mouse is open; its `usb_ids` are the listed ids.
    pub caps: &'static Caps,
    /// Caps of a mouse of this family whose model is not listed: basic settings only. None = no family detection.
    pub basic: Option<&'static Caps>,
    /// (vendor id, usage page) pairs for `Driver::family`; used only with `basic`.
    pub family: &'static [(u16, u16)],
    /// Every report this protocol may send.
    pub allowed: fn(&Xfer) -> bool,
    /// Open with query-only access when read/write is refused (feature reports only).
    pub shared: bool,
    /// Answers (input reports and GET_FEATURE) come from a second collection of the same device, e.g. on Windows where
    /// each top-level collection is its own path: (usage page, usage or None).
    pub reply: Option<(u16, Option<u16>)>,
    /// Feature report ids that live on the reply collection (SET and GET) instead of the command one.
    pub rx_feature: &'static [u8],
    /// Which collection paths may be used: (collection, as the reply path). `any_path` = every one on the page.
    pub path_ok: fn(&hid::Collection, bool) -> bool,
}

/// `Spec::path_ok` that takes every path on the config page.
pub fn any_path(_: &hid::Collection, _: bool) -> bool {
    true
}

/// A mouse the protocol recognised on the open collection.
#[derive(Clone, Debug)]
pub struct Ident {
    pub model: String,
    pub caps: &'static Caps,
    /// In the protocol's model list (false = came in by its family: basic caps).
    pub known: bool,
    pub mode: &'static str,
    /// The mouse is on its own cable (not a receiver).
    pub cable: bool,
}

pub const MODE_CABLE: &str = "Kabel USB";
pub const MODE_DONGLE: &str = "2.4 GHz";

pub trait Proto: Send {
    fn spec(&self) -> &'static Spec;
    /// Read-only identify on a freshly opened collection of `vid:pid` with HID product string `name` (`listed`: the id is in `spec().caps.usb_ids`).
    /// None = not this protocol, or the mouse did not answer: the engine closes it again.
    fn identify(&mut self, l: &mut dyn Link, vid: u16, pid: u16, name: &str, listed: bool) -> Option<Ident>;
    /// The mouse's settings now.
    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String>;
    /// Writes what differs between `cur` (just read) and `new` (checked against the caps).
    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String>;
    /// What this mouse takes over the link in use, once identified (`State.limits`); the engine refuses other rates.
    fn limits(&self) -> Option<Limits> {
        None
    }
    fn battery(&mut self, _l: &mut dyn Link) -> Option<Battery> {
        None
    }
    fn firmware(&mut self, _l: &mut dyn Link) -> Option<Firmware> {
        None
    }
}

/// `rate_idx` 0 = the mouse's rate is not one Wispmouse knows: kept as it is.
pub const KEEP: u8 = 0;

/// What a read-back must show after `new` was written (every field the caps let the user set).
pub fn matches(c: &Caps, new: &Settings, got: &Settings) -> bool {
    let n = new.dpi_count as usize;
    (c.rates_hz.is_empty() || new.rate_idx == KEEP || new.rate_idx == got.rate_idx)
        && got.dpi_count == new.dpi_count
        && got.dpi[..n] == new.dpi[..n]
        && new.active_stage == got.active_stage
        && (c.debounce_max == 0 || new.debounce_ms == got.debounce_ms)
        && (!c.scroll_reverse || new.scroll_reversed == got.scroll_reversed)
        && new.extras.iter().all(|(k, v)| got.extras.get(k) == Some(v))
}

/// `new` / `cur` as `check_settings` takes them: a kept rate is the first one.
fn for_check(s: &Settings) -> Settings {
    let mut s = s.clone();
    if s.rate_idx == KEEP {
        s.rate_idx = 1;
    }
    s
}

struct HidLink<'a> {
    dev: &'a mut hid::Device,
    /// Where answers come from, when not `dev`.
    rx: Option<&'a mut hid::Device>,
    rx_feature: &'static [u8],
    allowed: fn(&Xfer) -> bool,
}

impl Link for HidLink<'_> {
    fn send(&mut self, x: &Xfer) -> Result<(), String> {
        if !(self.allowed)(x) {
            return Err(format!("frame {:02X?} tidak ada di whitelist", &x.data()[..x.data().len().min(8)]));
        }
        match x {
            Xfer::Feature(id, d) => match self.rx.as_deref_mut() {
                Some(rx) if self.rx_feature.contains(id) => rx.set_feature(*id, d),
                _ => self.dev.set_feature(*id, d),
            },
            Xfer::Output(id, d) => self.dev.write_report(*id, d).map(|_| ()),
        }
    }
    fn get_feature(&mut self, id: u8) -> Result<Vec<u8>, String> {
        match self.rx.as_deref_mut() {
            Some(rx) if self.rx_feature.contains(&id) => rx.get_feature(id),
            _ => self.dev.get_feature(id),
        }
    }
    fn read(&mut self, ms: u64) -> Result<Option<Vec<u8>>, String> {
        let mut buf = [0u8; 1025];
        let dev = match self.rx.as_deref_mut() {
            Some(rx) => rx,
            None => &mut *self.dev,
        };
        let n = dev.read_timeout(&mut buf, ms as i32)?;
        Ok((n > 0).then(|| buf[..n].to_vec()))
    }
}

/// Test transport: answers with a closure, keeps every report sent.
#[cfg(test)]
pub struct Sim {
    pub sent: Vec<Xfer>,
    pub queue: std::collections::VecDeque<Vec<u8>>,
    pub on_send: Box<dyn FnMut(&Xfer, &mut std::collections::VecDeque<Vec<u8>>) + Send>,
    pub on_get: Box<dyn FnMut(u8) -> Vec<u8> + Send>,
    pub allowed: fn(&Xfer) -> bool,
}

#[cfg(test)]
impl Sim {
    pub fn new(allowed: fn(&Xfer) -> bool) -> Sim {
        Sim { sent: Vec::new(), queue: Default::default(), on_send: Box::new(|_, _| {}), on_get: Box::new(|id| vec![id]), allowed }
    }

    /// The same mouse, plugged in as Windows shows it (`replay::feature_mouse`).
    pub fn plug(mut self, vid: u16, pid: u16, c: hid::Collection) -> crate::replay::Replay {
        crate::replay::feature_mouse(vid, pid, "Test", &[c], move |f| match f {
            Some(d) => {
                let x = Xfer::Feature(0, d.to_vec());
                assert!((self.allowed)(&x), "not whitelisted: {x:02X?}");
                (self.on_send)(&x, &mut self.queue);
                vec![]
            }
            None => (self.on_get)(0)[1..].to_vec(),
        })
    }
}

#[cfg(test)]
impl Link for Sim {
    fn send(&mut self, x: &Xfer) -> Result<(), String> {
        assert!((self.allowed)(x), "not whitelisted: {x:02X?}");
        self.sent.push(x.clone());
        (self.on_send)(x, &mut self.queue);
        Ok(())
    }
    fn get_feature(&mut self, id: u8) -> Result<Vec<u8>, String> {
        Ok((self.on_get)(id))
    }
    fn read(&mut self, _ms: u64) -> Result<Option<Vec<u8>>, String> {
        Ok(self.queue.pop_front())
    }
}

/// Caps of a mouse that is only recognised (no settings): name, model and, where proven, its battery.
pub const fn detect_caps(id: &'static str, name: &'static str, models: &'static [&'static str], battery: bool, ids: &'static [(u16, u16)]) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: false,
        dpi_min: 0,
        dpi_max: 0,
        dpi_step: 1,
        rates_hz: &[],
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 0,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery,
        extras: &[],
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: ids,
    }
}

/// The driver around one protocol.
pub struct Engine<P: Proto> {
    pub proto: P,
    dev: Option<hid::Device>,
    rx: Option<hid::Device>,
    ident: Option<Ident>,
    present: Vec<(u16, u16)>,
    #[cfg(test)]
    pub sim: Option<Sim>,
}

impl<P: Proto> Engine<P> {
    pub fn new(proto: P) -> Self {
        Engine {
            proto,
            dev: None,
            rx: None,
            ident: None,
            present: Vec::new(),
            #[cfg(test)]
            sim: None,
        }
    }

    fn spec(&self) -> &'static Spec {
        self.proto.spec()
    }

    /// Runs `f` with the protocol and the open link.
    fn with<T>(&mut self, f: impl FnOnce(&mut P, &mut dyn Link) -> T) -> Option<T> {
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return Some(f(&mut self.proto, sim));
        }
        let allowed = self.proto.spec().allowed;
        let dev = self.dev.as_mut()?;
        let mut link = HidLink { dev, rx: self.rx.as_mut(), rx_feature: self.proto.spec().rx_feature, allowed };
        Some(f(&mut self.proto, &mut link))
    }

    /// Listed ids and family ids of this protocol that are plugged in.
    fn scan(&self) -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        let spec = self.spec();
        let mut out: Vec<(u16, u16)> = spec.caps.usb_ids.iter().copied().filter(|id| ids.contains(id)).collect();
        if spec.basic.is_some() {
            for (vid, page) in spec.family {
                for pid in super::unlisted(*vid, *page) {
                    if !out.contains(&(*vid, pid)) {
                        out.push((*vid, pid));
                    }
                }
            }
        }
        out
    }

    fn read_into(&mut self, cx: &Ctx) -> Result<Settings, String> {
        let s = self.with(|p, l| p.read(l)).ok_or("device belum dibuka")??;
        let s2 = s.clone();
        let limits = self.proto.limits();
        cx.update(|st| {
            st.settings = Some(s2);
            if limits.is_some() {
                st.limits = limits;
            }
            st.responding = true;
        });
        Ok(s)
    }

    #[cfg(test)]
    pub fn set_ident(&mut self, i: Ident) {
        self.ident = Some(i);
    }
}

impl<P: Proto> Driver for Engine<P> {
    fn caps(&self) -> &'static Caps {
        self.ident.as_ref().map_or(self.spec().caps, |i| i.caps)
    }

    fn family(&self) -> &'static [(u16, u16)] {
        if self.spec().basic.is_some() { self.spec().family } else { &[] }
    }

    fn model_known(&self) -> bool {
        self.ident.as_ref().is_none_or(|i| i.known)
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        if present.is_empty() {
            return Connect::Absent;
        }
        let spec = self.spec();
        let mut last_err = None;
        for &(vid, pid) in &present {
            let listed = spec.caps.usb_ids.contains(&(vid, pid));
            for (v, page, usage) in spec.pages.iter().filter(|p| p.0 == vid) {
                for (path, name) in hid::find_named(*v, pid, *page, *usage) {
                    if !hid::collection(&path).is_some_and(|c| (spec.path_ok)(&c, false)) {
                        continue;
                    }
                    let dev = if spec.shared { hid::Device::open_shared(&path) } else { hid::Device::open(&path) };
                    match dev {
                        Ok(d) => {
                            self.dev = Some(d);
                            if let Some((rp, ru)) = spec.reply {
                                let rx = hid::find_named(vid, pid, rp, ru)
                                    .into_iter()
                                    .filter(|(p, _)| *p != path && hid::collection(p).is_some_and(|c| (spec.path_ok)(&c, true)))
                                    .find_map(|(p, _)| if spec.shared { hid::Device::open_shared(&p) } else { hid::Device::open(&p) }.ok());
                                if rx.is_none() {
                                    self.dev = None;
                                    continue;
                                }
                                self.rx = rx;
                            }
                            let Some(id) = self.with(|p, l| p.identify(l, vid, pid, &name, listed)).flatten() else {
                                self.dev = None;
                                self.rx = None;
                                continue;
                            };
                            let (mode, cable) = (id.mode, id.cable);
                            self.ident = Some(id);
                            self.present = present.clone();
                            cx.update(|s| {
                                s.connected = true;
                                s.responding = false;
                                s.cable = cable;
                                s.mode = Some(mode.into());
                                s.error = None;
                            });
                            return Connect::Ok;
                        }
                        Err(e) => last_err = Some(e),
                    }
                }
            }
        }
        match last_err {
            Some(e) => {
                cx.update(|s| s.error = Some(format!("Mouse {} terdeteksi, tapi gagal dibuka: {e}", spec.brand)));
                Connect::Failed
            }
            None => Connect::Absent,
        }
    }

    fn is_open(&self) -> bool {
        self.dev.is_some() || self.sim_open()
    }

    fn release(&mut self) {
        self.dev = None;
        self.rx = None;
        self.ident = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        let Some(id) = self.ident.clone() else { return };
        let fw = self.with(|p, l| p.firmware(l)).flatten();
        let bat = if self.caps().battery { self.with(|p, l| p.battery(l)).flatten() } else { None };
        if !self.caps().settings {
            // detected only: nothing to read, the mouse is there
            cx.update(|s| s.responding = true);
        } else if let Err(e) = self.read_into(cx) {
            return cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            });
        }
        let caps = self.caps();
        cx.update(|s| {
            s.firmware = Some(fw.unwrap_or_else(|| Firmware {
                name: id.model.clone(),
                receiver: String::new(),
                mouse: String::new(),
                model: id.model.clone(),
                max_dpi: caps.dpi_max,
            }));
            if bat.is_some() {
                s.battery = bat;
            }
            s.battery_none = !caps.battery;
            s.error = None;
        });
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        if !self.caps().battery {
            return None;
        }
        self.with(|p, l| p.battery(l)).flatten()
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if !self.caps().settings {
            return Ok(None);
        }
        self.read_into(cx).map(Some).map_err(|e| format!("baca setting gagal: {e}"))
    }

    fn pump(&mut self, _cx: &Ctx) {
        // these mice send nothing the window needs on their own; stale answers are dropped before each request
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        if self.ident.is_none() {
            return Err("model mouse belum dikenali".into());
        }
        let caps = self.caps();
        if !caps.settings {
            return Err("Mouse ini belum bisa diatur.".into());
        }
        let cur = self.read_into(cx).map_err(|e| format!("baca setting gagal: {e}"))?;
        check_settings(caps, caps.dpi_max, &for_check(&new), &for_check(&cur))?;
        if new.rate_idx != KEEP && new.rate_idx != cur.rate_idx {
            let hz = caps.rates_hz.get(new.rate_idx as usize - 1).copied().unwrap_or(0);
            if self.proto.limits().and_then(|l| l.rates_hz).is_some_and(|r| !r.contains(&hz)) {
                return Err(format!("polling {hz} Hz tidak didukung receiver atau kabel ini"));
            }
        }
        let sent = self.with(|p, l| p.write(l, &cur, &new)).ok_or("device belum dibuka")?;
        let got = self.read_into(cx);
        let why = match (sent, &got) {
            (Ok(()), Ok(g)) if matches(caps, &new, g) => return Ok(()),
            // refused before anything reached the mouse
            (Err(e), Ok(g)) if *g == cur => return Err(e),
            (Err(e), _) => e,
            (_, Err(e)) => format!("baca ulang setting gagal: {e}"),
            _ => "mouse tidak menyimpan semua setting (dibaca ulang berbeda)".into(),
        };
        // put back what the mouse had, then show what it holds now; unread = it may hold everything that was asked for
        let holds = got.unwrap_or(new);
        if holds != cur {
            let _ = self.with(|p, l| p.write(l, &holds, &cur));
        }
        // an old rate Wispmouse does not write (`KEEP`) cannot be put back
        let back = self.read_into(cx).is_ok_and(|s| s.rate_idx == cur.rate_idx && matches(caps, &cur, &s));
        Err(super::after_rollback(why, back))
    }
}

impl<P: Proto> Engine<P> {
    #[cfg(test)]
    fn sim_open(&self) -> bool {
        self.sim.is_some()
    }
    #[cfg(not(test))]
    fn sim_open(&self) -> bool {
        false
    }
}

/// Basic caps for a model of the family that is not listed: settings only, never buttons, macros, light or profiles.
#[cfg(test)]
pub fn assert_basic(c: &Caps) {
    assert!(!c.verified && c.settings && !c.buttons && !c.macros && !c.onboard_autoclick, "{}", c.id);
    assert!(c.onboard.lighting.is_none() && c.onboard.remappable.is_empty() && c.onboard.profiles == 0, "{}", c.id);
    assert!(!c.onboard.save_permanent && c.onboard.macro_slots == 0, "{}", c.id);
    assert!(c.rates_hz.iter().all(|&r| r < 8000), "{}", c.id);
}

#[cfg(test)]
pub mod testkit {
    use super::*;
    use crate::device::State;
    use std::sync::{Arc, Mutex};

    pub fn ctx() -> (Ctx, Arc<Mutex<State>>) {
        let shared = Arc::new(Mutex::new(State::default()));
        (Ctx { shared: shared.clone(), on_event: Box::new(|_, _| {}) }, shared)
    }

    pub fn ident(model: &str, caps: &'static Caps, known: bool) -> Ident {
        Ident { model: model.into(), caps, known, mode: MODE_CABLE, cable: true }
    }
}

#[cfg(test)]
mod tests {
    use super::testkit::*;
    use super::*;

    /// A mouse with one DPI value: `fail_reads` counts reads that go unanswered after the first write, `stuck` = it
    /// keeps the wrong value whatever is written.
    struct Toy {
        dpi: u16,
        writes: Vec<u16>,
        lossy: bool,
        stuck: bool,
        fail_reads: usize,
    }
    static CAPS: Caps = Caps { settings: true, dpi_min: 50, dpi_max: 1600, dpi_step: 50, max_stages: 1, ..detect_caps("toy", "Toy", &[], false, &[]) };
    static SPEC: Spec = Spec {
        brand: "Toy",
        pages: &[],
        caps: &CAPS,
        basic: None,
        family: &[],
        allowed: |_| true,
        shared: false,
        reply: None,
        rx_feature: &[],
        path_ok: any_path,
    };

    impl Proto for Toy {
        fn spec(&self) -> &'static Spec {
            &SPEC
        }
        fn identify(&mut self, _: &mut dyn Link, _: u16, _: u16, _: &str, _: bool) -> Option<Ident> {
            None
        }
        fn read(&mut self, _: &mut dyn Link) -> Result<Settings, String> {
            if !self.writes.is_empty() && self.fail_reads > 0 {
                self.fail_reads -= 1;
                return Err("diam".into());
            }
            let mut s = crate::protocol::DEFAULT_SETTINGS;
            (s.dpi_count, s.active_stage, s.dpi[0]) = (1, 1, self.dpi);
            (s.rate_idx, s.debounce_ms) = (KEEP, 0);
            Ok(s)
        }
        fn write(&mut self, _: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
            if cur.dpi[0] != new.dpi[0] {
                self.writes.push(new.dpi[0]);
                self.dpi = if self.stuck || (self.lossy && self.writes.len() == 1) { 50 } else { new.dpi[0] };
            }
            Ok(())
        }
    }

    fn apply(lossy: bool, stuck: bool, fail_reads: usize) -> (Result<(), String>, Vec<u16>, u16) {
        let mut e = Engine::new(Toy { dpi: 800, writes: vec![], lossy, stuck, fail_reads });
        e.sim = Some(Sim::new(|_| true));
        e.set_ident(ident("Toy", &CAPS, true));
        let (cx, _) = ctx();
        let mut new = e.read_into(&cx).unwrap();
        new.dpi[0] = 1200;
        let r = e.apply_settings(&cx, new);
        (r, e.proto.writes, e.proto.dpi)
    }

    #[test]
    fn a_failed_apply_is_put_back_and_says_whether_it_worked() {
        assert_eq!(apply(false, false, 0), (Ok(()), vec![1200], 1200));
        // read back differently
        let (r, w, dpi) = apply(true, false, 0);
        assert_eq!((w, dpi), (vec![1200, 800], 800));
        assert!(r.unwrap_err().ends_with(", dikembalikan"));
        // the read-back fails: the old values are written all the same
        let (r, w, dpi) = apply(false, false, 1);
        assert_eq!((w, dpi), (vec![1200, 800], 800));
        assert!(r.unwrap_err().ends_with("diam, dikembalikan"));
        // the mouse never takes the old value again, or no longer answers
        for (stuck, silent) in [(true, 0), (false, 9)] {
            let (r, w, _) = apply(false, stuck, silent);
            assert_eq!(w, [1200, 800]);
            assert!(r.unwrap_err().contains("gagal dikembalikan"));
        }
    }
}
