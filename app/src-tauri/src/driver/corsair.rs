//! Corsair mice: the legacy "NXP" protocol (NIGHTSWORD RGB, IRONCLAW RGB wired) and "Bragi" (SCIMITAR RGB ELITE,
//! IRONCLAW RGB WIRELESS, SCIMITAR ELITE WIRELESS SE and the SLIPSTREAM receivers). Two driver instances, one per protocol.
//!
//! Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/corsair/index.ts, src/corsair/bragi.ts,
//! src/drivers/corsair/hid.ts, src/drivers/corsair/bragi-hid.ts, and the captures corsair-nightsword,
//! corsair-ironclaw-rgb, corsair-ironclaw-rgb-wireless, corsair-scimitar-rgb-elite, corsair-scimitar-elite-wireless-se
//! (docs/corsair-protocol.md). Nothing here was tried on a mouse: no Corsair device was plugged in while writing it.
//!
//! - Legacy: usage page 0xFFC2 usage 4, 64-byte FEATURE reports on id 0. GET = set feature + (20 ms) + get feature, the
//!   reply echoes request bytes 0..3. A SET has no reply (confirmed by a GET). DPI is big-endian in replies and
//!   little-endian in SETs. Writes use profile byte 0 (live): they are gone after a power cycle.
//! - Bragi: usage page 0xFF42 (the collection that takes output reports), output/input reports without id, 64 or 128
//!   bytes. `[0x08|slot, cmd, prop, 0, value LE]` answered by `[slot, cmd, status, value LE]`.
//!
//! Safety: every frame passes `l_allowed` / `b_allowed` right before it is sent. Never sent: polling-rate writes (the mouse
//! re-enumerates), profile / key / lighting resources, handle commands, firmware, pairing, anything not listed there.
//! Unknown models of the family get basic caps: legacy = DPI of up to 3 stages (read back, rolled back on mismatch);
//! Bragi = read-only.

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Onboard, TOGGLE};
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x1B1C;
const PAGE_LEGACY: u16 = 0xFFC2;
const USAGE_LEGACY: u16 = 4;
const PAGE_BRAGI: u16 = 0xFF42;
const MODE_CABLE: &str = "Kabel USB";
const MODE_DONGLE: &str = "2.4 GHz";
const WAIT: Duration = Duration::from_millis(20);
const REPLY_MS: u64 = 1000;

const DPI_MIN: u16 = 100;
const DPI_MAX: u16 = 18000;
const KEEP: u8 = 0;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Proto {
    Legacy,
    Bragi,
}

// ---------- models and caps ----------

struct LModel {
    pid: u16,
    name: &'static str,
    /// Numbered DPI slots (d1..) that keep a value; d0 is the Sniper slot and is never written.
    slots: u8,
    caps: &'static Caps,
}

struct BMouse {
    pid: u16,
    name: &'static str,
    caps: &'static Caps,
    /// Live DPI (0x21/0x22) can be written in hardware mode.
    write_dpi: bool,
    /// 0 = no brightness write, 1 = direct write, 2 = between mode 2 and mode 1 (hardware mode refuses SETs).
    bright: u8,
}

const LIFT_L: &[(u16, &str)] = &[(1, "Rendah"), (3, "Sedang"), (5, "Tinggi")];
const LIFT_B: &[(u16, &str)] = &[(2, "Rendah"), (3, "Sedang"), (4, "Tinggi")];
const BRIGHT: &[(u16, &str)] = &[(0, "0 %"), (33, "33 %"), (66, "66 %"), (100, "100 %")];

static EXTRAS_L: [Extra; 2] = [
    Extra { key: "lod", label: "Lift-off distance", options: LIFT_L },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
];
static EXTRAS_SCIMITAR: [Extra; 3] = [
    Extra { key: "lod", label: "Lift-off distance", options: LIFT_B },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "brightness", label: "Kecerahan lampu", options: BRIGHT },
];
static EXTRAS_IRONCLAW: [Extra; 1] = [Extra { key: "brightness", label: "Kecerahan lampu", options: BRIGHT }];

const LEGACY_IDS: &[(u16, u16)] = &[(VID, 0x1B5C), (VID, 0x1B5D)];
const BRAGI_IDS: &[(u16, u16)] =
    &[(VID, 0x1B4C), (VID, 0x1BE3), (VID, 0x2B22), (VID, 0x1B66), (VID, 0x1BDC), (VID, 0x2B00)];
const RECEIVERS: &[u16] = &[0x1B66, 0x1BDC, 0x2B00];
const LEGACY_MODELS: &[&str] = &["Corsair NIGHTSWORD RGB", "Corsair IRONCLAW RGB"];
const BRAGI_MODELS: &[&str] =
    &["Corsair SCIMITAR RGB ELITE", "Corsair IRONCLAW RGB WIRELESS", "Corsair SCIMITAR ELITE WIRELESS SE"];

#[allow(clippy::too_many_arguments)]
const fn caps(
    id: &'static str,
    name: &'static str,
    models: &'static [&'static str],
    settings: bool,
    max_stages: u8,
    extras: &'static [Extra],
    battery: bool,
    volatile: bool,
    usb_ids: &'static [(u16, u16)],
) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings,
        dpi_min: if settings { DPI_MIN } else { 0 },
        dpi_max: if settings { DPI_MAX } else { 0 },
        dpi_step: if settings { 50 } else { 1 },
        // polling writes make the mouse re-enumerate: not offered
        rates_hz: &[],
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery,
        extras,
        reset: false,
        onboard: Onboard { stages_editable: max_stages > 1, settings_volatile: volatile, ..super::NO_ONBOARD },
        official_app: Some("iCUE"),
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: Some("iCUE.exe"),
        usb_ids,
    }
}

pub static L_NIGHTSWORD: Caps =
    caps("corsair-legacy", "Corsair", LEGACY_MODELS, true, 5, &EXTRAS_L, false, true, LEGACY_IDS);
static L_IRONCLAW: Caps = caps("corsair-legacy", "Corsair", LEGACY_MODELS, true, 3, &EXTRAS_L, false, true, LEGACY_IDS);
static L_BASIC: Caps = caps("corsair-legacy", "Corsair", LEGACY_MODELS, true, 3, &[], false, true, LEGACY_IDS);

pub static B_SCIMITAR: Caps =
    caps("corsair-bragi", "Corsair", BRAGI_MODELS, true, 1, &EXTRAS_SCIMITAR, false, true, BRAGI_IDS);
static B_IRONCLAW: Caps = caps("corsair-bragi", "Corsair", BRAGI_MODELS, true, 1, &EXTRAS_IRONCLAW, true, false, BRAGI_IDS);
static B_READONLY: Caps = caps("corsair-bragi", "Corsair", BRAGI_MODELS, false, 0, &[], true, false, BRAGI_IDS);

static LMODELS: [LModel; 2] = [
    LModel { pid: 0x1B5C, name: "NIGHTSWORD RGB", slots: 5, caps: &L_NIGHTSWORD },
    LModel { pid: 0x1B5D, name: "IRONCLAW RGB", slots: 3, caps: &L_IRONCLAW },
];
static BMICE: [BMouse; 3] = [
    BMouse { pid: 0x1BE3, name: "SCIMITAR RGB ELITE", caps: &B_SCIMITAR, write_dpi: true, bright: 1 },
    BMouse { pid: 0x1B4C, name: "IRONCLAW RGB WIRELESS", caps: &B_IRONCLAW, write_dpi: false, bright: 2 },
    BMouse { pid: 0x2B22, name: "SCIMITAR ELITE WIRELESS SE", caps: &B_READONLY, write_dpi: false, bright: 0 },
];

pub static LEGACY: Model = Model { proto: Proto::Legacy };
pub static BRAGI: Model = Model { proto: Proto::Bragi };

pub struct Model {
    proto: Proto,
}

// ---------- legacy frames ----------

pub fn l_frame(b: &[u8]) -> Vec<u8> {
    let mut v = b.to_vec();
    v.resize(64, 0);
    v
}
pub fn l_ident() -> Vec<u8> {
    l_frame(&[0x0E, 0x01, 0x00])
}
pub fn l_get(sub: u8) -> Vec<u8> {
    l_frame(&[0x0E, 0x13, sub, 0])
}
pub fn l_set_stage(slot: u8) -> Vec<u8> {
    l_frame(&[0x07, 0x13, 0x02, 0, slot])
}
pub fn l_set_mask(mask: u8) -> Vec<u8> {
    l_frame(&[0x07, 0x13, 0x05, 0, mask])
}
/// DPI is little-endian here; the colour must always be sent or the stage colour is cleared.
pub fn l_set_dpi(slot: u8, x: u16, y: u16, rgb: [u8; 3]) -> Vec<u8> {
    l_frame(&[0x07, 0x13, 0xD0 | slot, 0, (x != y) as u8, x as u8, (x >> 8) as u8, y as u8, (y >> 8) as u8, rgb[0], rgb[1], rgb[2]])
}
pub fn l_set_lift(h: u8) -> Vec<u8> {
    l_frame(&[0x07, 0x13, 0x03, 0, h])
}
pub fn l_set_snap(on: bool) -> Vec<u8> {
    l_frame(&[0x07, 0x13, 0x04, 0, on as u8])
}

fn le16(a: u8, b: u8) -> u16 {
    a as u16 | (b as u16) << 8
}
fn be16(a: u8, b: u8) -> u16 {
    (a as u16) << 8 | b as u16
}

/// The only legacy frames ever sent.
pub fn l_allowed(f: &[u8]) -> bool {
    if f.len() != 64 {
        return false;
    }
    let zero = |n: usize| f[n..].iter().all(|&b| b == 0);
    match (f[0], f[1]) {
        (0x0E, 0x01) => zero(2),
        (0x0E, 0x13) => f[3] == 0 && matches!(f[2], 2..=5 | 0xD0..=0xD5) && zero(4),
        (0x07, 0x13) if f[3] == 0 => match f[2] {
            2 => f[4] <= 5 && zero(5),
            3 => (1..=5).contains(&f[4]) && zero(5),
            4 => f[4] <= 1 && zero(5),
            5 => f[4] <= 0x3F && zero(5),
            0xD0..=0xD5 => {
                let (x, y) = (le16(f[5], f[6]), le16(f[7], f[8]));
                f[4] == (x != y) as u8 && (DPI_MIN..=DPI_MAX).contains(&x) && (DPI_MIN..=DPI_MAX).contains(&y) && zero(12)
            }
            _ => false,
        },
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq)]
struct LState {
    mask: u8,
    cur: u8,
    stages: [(u16, u16, [u8; 3]); 6],
    lift: u8,
    snap: u8,
}

fn fw_text(w: u16) -> String {
    format!("{}.{:02x}", w >> 8, w & 0xFF)
}

/// Lift-off raw 1..5 as the nearest of the three offered values.
fn lift_option(raw: u8) -> Option<u16> {
    match raw {
        1 | 2 => Some(1),
        3 => Some(3),
        4 | 5 => Some(5),
        _ => None,
    }
}

// ---------- Bragi frames ----------

pub fn b_get(slot: u8, prop: u8) -> Vec<u8> {
    vec![0x08 | slot, 0x02, prop, 0]
}
fn b_set(slot: u8, prop: u8, v: &[u8]) -> Vec<u8> {
    let mut f = vec![0x08 | slot, 0x01, prop, 0];
    f.extend_from_slice(v);
    f
}
pub fn b_set_dpi(slot: u8, axis_y: bool, dpi: u16) -> Vec<u8> {
    b_set(slot, if axis_y { 0x22 } else { 0x21 }, &dpi.to_le_bytes())
}
pub fn b_set_brightness(slot: u8, percent: u8) -> Vec<u8> {
    b_set(slot, 0x02, &(percent as u16 * 10).to_le_bytes())
}
pub fn b_set_mode(slot: u8, mode: u8) -> Vec<u8> {
    b_set(slot, 0x03, &[mode, 0])
}
pub fn b_set_lift(slot: u8, v: u8) -> Vec<u8> {
    b_set(slot, 0x06, &[v, 0])
}
pub fn b_set_snap(slot: u8, on: bool) -> Vec<u8> {
    b_set(slot, 0x07, &[on as u8, 0])
}

/// The only Bragi frames ever sent: property GETs and the SETs proven by OpenMouse hardware checks. Never the polling
/// rate (0x01), handle / resource commands, or anything else.
pub fn b_allowed(f: &[u8]) -> bool {
    if f.len() < 4 || f[0] & 0xF8 != 0x08 || f[3] != 0 {
        return false;
    }
    let rest_zero = |n: usize| f[n..].iter().all(|&b| b == 0);
    let v16 = || if f.len() >= 6 { le16(f[4], f[5]) } else { u16::MAX };
    match f[1] {
        2 => f.len() == 4 && matches!(f[2], 0x01 | 0x02 | 0x03 | 0x06 | 0x07 | 0x0F | 0x10 | 0x11 | 0x12 | 0x13 | 0x21 | 0x22 | 0x36),
        1 => match f[2] {
            0x21 | 0x22 => f.len() == 6 && (DPI_MIN..=DPI_MAX).contains(&v16()),
            0x02 => f.len() == 6 && matches!(v16(), 0 | 330 | 660 | 1000),
            0x03 => f.len() == 6 && matches!(f[4], 1 | 2) && rest_zero(5),
            0x06 => f.len() == 6 && (2..=4).contains(&f[4]) && f[5] == 0,
            0x07 => f.len() == 6 && f[4] <= 1 && f[5] == 0,
            _ => false,
        },
        _ => false,
    }
}

type Sim = Box<dyn FnMut(&[u8]) -> Result<Vec<u8>, String> + Send>;

pub struct Corsair {
    proto: Proto,
    dev: Option<hid::Device>,
    present: Vec<(u16, u16)>,
    lmodel: Option<&'static LModel>,
    bmouse: Option<&'static BMouse>,
    /// Connected through the family with a model not in the tables.
    unknown: bool,
    slot: u8,
    receiver: bool,
    /// Product id of the open interface (legacy: from its ident).
    pid: u16,
    sim: Option<Sim>,
}

impl Corsair {
    pub fn new(m: &'static Model) -> Corsair {
        Corsair { proto: m.proto, dev: None, present: Vec::new(), lmodel: None, bmouse: None, unknown: false, slot: 0, receiver: false, pid: 0, sim: None }
    }

    fn own_ids(&self) -> &'static [(u16, u16)] {
        if self.proto == Proto::Legacy { LEGACY_IDS } else { BRAGI_IDS }
    }

    /// Plugged ids of ours, plus unlisted ones of the vendor (cheap: no descriptors read).
    fn scan(&self) -> Vec<(u16, u16)> {
        hid::present_ids().into_iter().filter(|id| id.0 == VID && (self.own_ids().contains(id) || super::is_unlisted(*id))).collect()
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }

    // ----- legacy transport -----

    fn l_send(&mut self, f: &[u8]) -> Result<(), String> {
        if !l_allowed(f) {
            return Err(format!("frame {:02X?} tidak ada di whitelist Corsair", &f[..6]));
        }
        if let Some(sim) = self.sim.as_mut() {
            sim(f)?;
            return Ok(());
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.set_feature(0, f)?;
        sleep(WAIT);
        Ok(())
    }

    fn l_req(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
        if !l_allowed(f) {
            return Err(format!("frame {:02X?} tidak ada di whitelist Corsair", &f[..6]));
        }
        if let Some(sim) = self.sim.as_mut() {
            return sim(f);
        }
        for _ in 0..3 {
            let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
            dev.set_feature(0, f)?;
            sleep(WAIT);
            let mut r = dev.get_feature(0)?;
            if r.len() >= 65 {
                r.remove(0);
            }
            if r.len() >= 12 && r[..4] == f[..4] {
                return Ok(r);
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn l_byte(&mut self, f: &[u8]) -> Result<u8, String> {
        Ok(self.l_req(f)?[4])
    }

    /// (firmware word, vendor id, product id) of the identify reply.
    fn l_identify(&mut self) -> Result<(u16, u16, u16), String> {
        let r = self.l_req(&l_ident())?;
        Ok((le16(r[8], r[9]), le16(r[12], r[13]), le16(r[14], r[15])))
    }

    fn l_limit(&self) -> u8 {
        self.lmodel.map_or(3, |m| m.slots)
    }

    /// Enabled numbered slots within the model's limit.
    fn l_slots(&self, mask: u8) -> Vec<u8> {
        (1..=self.l_limit()).filter(|s| mask >> s & 1 == 1).collect()
    }

    fn l_read(&mut self) -> Result<LState, String> {
        let mask = self.l_byte(&l_get(5))?;
        let cur = self.l_byte(&l_get(2))?;
        let lift = self.l_byte(&l_get(3))?;
        let snap = self.l_byte(&l_get(4))?;
        let mut stages = [(0u16, 0u16, [0u8; 3]); 6];
        for s in 0..6u8 {
            if mask >> s & 1 == 1 {
                let r = self.l_req(&l_get(0xD0 | s))?;
                stages[s as usize] = (be16(r[5], r[6]), be16(r[7], r[8]), [r[9], r[10], r[11]]);
            }
        }
        Ok(LState { mask, cur, stages, lift, snap })
    }

    fn l_settings(&self, st: &LState) -> Result<Settings, String> {
        let slots = self.l_slots(st.mask);
        if slots.is_empty() {
            return Err("tidak ada stage DPI yang aktif di mouse".into());
        }
        let mut dpi = [0u16; STAGES];
        for (i, s) in slots.iter().enumerate().take(STAGES) {
            dpi[i] = st.stages[*s as usize].0;
        }
        let active = slots.iter().position(|s| *s == st.cur).map_or(KEEP, |i| i as u8 + 1);
        let mut extras = BTreeMap::new();
        if self.lmodel.is_some() {
            if let Some(v) = lift_option(st.lift) {
                extras.insert("lod".to_string(), v);
            }
            extras.insert("angle_snap".to_string(), (st.snap != 0) as u16);
        }
        Ok(Settings { rate_idx: 1, dpi_count: slots.len() as u8, active_stage: active, dpi, scroll_reversed: false, debounce_ms: 0, extras })
    }

    fn l_read_into_state(&mut self, cx: &Ctx) -> Result<(LState, Settings), String> {
        let st = self.l_read()?;
        let set = self.l_settings(&st)?;
        let s2 = set.clone();
        cx.update(|s| {
            s.settings = Some(s2);
            s.responding = true;
        });
        Ok((st, set))
    }

    /// Puts `old` back (best effort) after a write that did not read back.
    fn l_restore(&mut self, old: &LState) {
        let now_mask = self.l_byte(&l_get(5)).unwrap_or(old.mask);
        if now_mask != old.mask {
            let _ = self.l_send(&l_set_mask(old.mask));
        }
        for s in 1..6u8 {
            if old.mask >> s & 1 == 1 {
                let (x, y, rgb) = old.stages[s as usize];
                let _ = self.l_send(&l_set_dpi(s, x, y, rgb));
            }
        }
        if old.cur <= 5 {
            let _ = self.l_send(&l_set_stage(old.cur));
        }
        if self.lmodel.is_some() {
            if (1..=5).contains(&old.lift) {
                let _ = self.l_send(&l_set_lift(old.lift));
            }
            let _ = self.l_send(&l_set_snap(old.snap != 0));
        }
    }

    fn l_write(&mut self, old: &LState, new: &Settings) -> Result<(), String> {
        let n = new.dpi_count as usize;
        let old_slots = self.l_slots(old.mask);
        let limit = self.l_limit();
        let mut st = old.clone();
        let slots: Vec<u8> = if n != old_slots.len() {
            // enable slots 1..=n; slots above the model's limit and the Sniper bit stay as they are
            let numbered: u8 = 0x3E;
            let within: u8 = numbered & ((1u16 << (limit + 1)) - 1) as u8;
            let want = (old.mask & !within) | (((1u16 << (n + 1)) - 2) as u8 & within);
            self.l_send(&l_set_mask(want))?;
            if self.l_byte(&l_get(5))? != want {
                return Err("mouse tidak menyimpan jumlah stage".into());
            }
            st = self.l_read()?;
            (1..=n as u8).collect()
        } else {
            old_slots
        };
        let template = old_slots_rgb(old, self.l_slots(old.mask).last().copied());
        for (i, slot) in slots.iter().enumerate() {
            let (x, y, mut rgb) = st.stages[*slot as usize];
            if x == 0 && y == 0 && rgb == [0, 0, 0] {
                rgb = template;
            }
            let want_x = new.dpi[i];
            let want_y = if y != x && (DPI_MIN..=DPI_MAX).contains(&y) { y } else { want_x };
            if (want_x, want_y) != (x, y) {
                self.l_send(&l_set_dpi(*slot, want_x, want_y, rgb))?;
            }
        }
        if new.active_stage != KEEP {
            let slot = slots[new.active_stage as usize - 1];
            if slot != old.cur {
                self.l_send(&l_set_stage(slot))?;
            }
        }
        if self.lmodel.is_some() {
            if let Some(v) = new.extras.get("lod") {
                if lift_option(old.lift) != Some(*v) {
                    self.l_send(&l_set_lift(*v as u8))?;
                }
            }
            if let Some(v) = new.extras.get("angle_snap") {
                if (old.snap != 0) as u16 != *v {
                    self.l_send(&l_set_snap(*v == 1))?;
                }
            }
        }
        Ok(())
    }

    fn l_apply(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let (old, cur) = self.l_read_into_state(cx).map_err(|e| format!("baca setting gagal: {e}"))?;
        let caps = self.caps();
        check_settings(caps, caps.dpi_max, &for_check(&new), &for_check(&cur))?;
        let sent = self.l_write(&old, &new);
        let after = self.l_read().and_then(|st| self.l_settings(&st).map(|s| (st, s)));
        let ok = sent.is_ok() && after.as_ref().is_ok_and(|(_, got)| l_matches(&new, got));
        if ok {
            if let Ok((_, got)) = after {
                cx.update(|s| s.settings = Some(got));
            }
            return Ok(());
        }
        self.l_restore(&old);
        let _ = self.l_read_into_state(cx);
        sent?;
        Err("mouse tidak menyimpan semua setting (dibaca ulang berbeda), dikembalikan".into())
    }

    fn l_read_all(&mut self, cx: &Ctx) {
        let Ok((fw, _, _)) = self.l_identify() else { return cx.update(|s| s.responding = false) };
        if let Err(e) = self.l_read_into_state(cx) {
            return cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            });
        }
        let name = self.lmodel.map_or("Corsair (model belum dikenal)", |m| m.name);
        let v = fw_text(fw);
        let max = self.caps().dpi_max;
        cx.update(|s| {
            s.firmware = Some(Firmware { name: format!("{name} v{v}"), receiver: String::new(), mouse: v.clone(), model: name.into(), max_dpi: max });
            s.battery_none = true;
            s.error = None;
        });
    }

    /// Read-only: a nonzero stage mask and an enabled numbered slot with a DPI inside the range (a keyboard has none).
    fn l_plausible(&mut self) -> bool {
        let Ok(mask) = self.l_byte(&l_get(5)) else { return false };
        (1..=5u8).filter(|s| mask >> s & 1 == 1).any(|s| {
            self.l_req(&l_get(0xD0 | s)).is_ok_and(|r| {
                let (x, y) = (be16(r[5], r[6]), be16(r[7], r[8]));
                (DPI_MIN..=DPI_MAX).contains(&x) && (DPI_MIN..=DPI_MAX).contains(&y)
            })
        })
    }

    fn l_connect(&mut self, cx: &Ctx) -> Connect {
        let ids = hid::present_ids();
        let mut cands: Vec<u16> = LMODELS.iter().map(|m| m.pid).filter(|p| ids.contains(&(VID, *p))).collect();
        for p in super::unlisted(VID, PAGE_LEGACY) {
            if is_mouse(p) && !cands.contains(&p) {
                cands.push(p);
            }
        }
        if cands.is_empty() {
            return Connect::Absent;
        }
        let mut last_err = None;
        for pid in cands {
            let Some(path) = hid::find_collection(VID, pid, None, PAGE_LEGACY, Some(USAGE_LEGACY)) else { continue };
            match hid::Device::open(&path) {
                Ok(d) => self.dev = Some(d),
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            }
            // read-only identify; anything that does not answer like a Corsair legacy mouse is released untouched
            match self.l_identify() {
                Ok((_, vid, p)) if vid == VID && p == pid => {}
                _ => {
                    self.release();
                    continue;
                }
            }
            self.lmodel = LMODELS.iter().find(|m| m.pid == pid);
            // old RGB keyboards speak the same protocol: an unknown device must show stage DPI like a mouse
            if self.lmodel.is_none() && !self.l_plausible() {
                self.release();
                continue;
            }
            self.pid = pid;
            self.unknown = self.lmodel.is_none();
            self.present = self.scan();
            cx.update(|s| {
                s.limits = None;
                s.connected = true;
                s.responding = false;
                s.cable = true;
                s.mode = Some(MODE_CABLE.into());
                s.error = None;
                s.battery_none = true;
            });
            return Connect::Ok;
        }
        if let Some(e) = last_err {
            cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
            return Connect::Failed;
        }
        Connect::Absent
    }

    // ----- Bragi transport -----

    fn b_exchange(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
        if !b_allowed(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist Corsair"));
        }
        if let Some(sim) = self.sim.as_mut() {
            return sim(f);
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        // as long as the reports of this mouse or receiver are
        let mut buf = vec![0u8; (dev.caps.in_len as usize).max(65)];
        while dev.read_timeout(&mut buf, 0)? > 0 {}
        dev.write_report(0, f)?;
        let end = Instant::now() + Duration::from_millis(REPLY_MS);
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
            if n == 0 {
                break;
            }
            // Windows always puts the report id (0) in front of a report without one
            let r = &buf[1..n];
            if r.len() >= 3 && r[0] & 7 == f[0] & 7 && r[1] == f[1] {
                return if r[2] == 0 { Ok(r.to_vec()) } else { Err(format!("Corsair properti 0x{:02X}: status {}", f[2], r[2])) };
            }
        }
        Err(format!("Corsair tidak menjawab properti 0x{:02X}", f[2]))
    }

    /// A property's value (bytes 3..7 little-endian).
    fn b_value(&mut self, slot: u8, prop: u8) -> Result<u32, String> {
        let r = self.b_exchange(&b_get(slot, prop))?;
        let at = |i: usize| r.get(i).copied().unwrap_or(0) as u32;
        Ok(at(3) | at(4) << 8 | at(5) << 16 | at(6) << 24)
    }

    fn b_set_checked(&mut self, f: &[u8]) -> Result<(), String> {
        self.b_exchange(f).map(|_| ())
    }

    /// Receiver: the lowest connected slot (bit n of property 0x36); slot 1 when the receiver does not say.
    fn b_slot(&mut self) -> Option<u8> {
        match self.b_value(0, 0x36) {
            Ok(bits) => (1..=7u8).find(|s| bits >> s & 1 == 1),
            Err(_) => Some(1),
        }
    }

    fn b_raw(&mut self) -> Result<BRaw, String> {
        let s = self.slot;
        let x = self.b_value(s, 0x21)?;
        let y = self.b_value(s, 0x22)?;
        let mode = self.b_value(s, 0x03)?;
        let extras = self.bmouse.map_or(&[][..], |m| m.caps.extras);
        let has = |k: &str| extras.iter().any(|e| e.key == k);
        let lift = if has("lod") { self.b_value(s, 0x06).ok() } else { None };
        let snap = if has("angle_snap") { self.b_value(s, 0x07).ok() } else { None };
        let bright = if has("brightness") { self.b_value(s, 0x02).ok() } else { None };
        Ok(BRaw { x: x as u16, y: y as u16, mode: mode as u8, lift, snap, bright })
    }

    fn b_settings(raw: &BRaw) -> Settings {
        let mut dpi = [0u16; STAGES];
        dpi[0] = raw.x;
        let mut extras = BTreeMap::new();
        if let Some(l @ 2..=4) = raw.lift {
            extras.insert("lod".to_string(), l as u16);
        }
        if let Some(v @ 0..=1) = raw.snap {
            extras.insert("angle_snap".to_string(), v as u16);
        }
        if let Some(b) = raw.bright.filter(|b| matches!(b, 0 | 330 | 660 | 1000)) {
            extras.insert("brightness".to_string(), (b / 10) as u16);
        }
        Settings { rate_idx: 1, dpi_count: 1, active_stage: 1, dpi, scroll_reversed: false, debounce_ms: 0, extras }
    }

    fn b_read_into_state(&mut self, cx: &Ctx) -> Result<(BRaw, Settings), String> {
        let raw = self.b_raw()?;
        let set = Self::b_settings(&raw);
        let s2 = set.clone();
        cx.update(|s| {
            s.settings = Some(s2);
            s.responding = true;
        });
        Ok((raw, set))
    }

    fn b_battery(&mut self) -> Option<Battery> {
        let s = self.slot;
        let level = self.b_value(s, 0x0F).ok()?;
        let charging = self.b_value(s, 0x10).ok() == Some(1);
        let pct = (level <= 1000).then(|| ((level + 5) / 10) as u8).filter(|p| (1..=100).contains(p));
        Some(Battery { percent: pct, charging, ..Battery::now() })
    }

    /// Back to hardware mode (mode 1), retried; Err while the mouse is still in software mode.
    fn b_hardware_mode(&mut self) -> Result<(), String> {
        let s = self.slot;
        for _ in 0..3 {
            let _ = self.b_set_checked(&b_set_mode(s, 1));
            if self.b_value(s, 0x03) == Ok(1) {
                return Ok(());
            }
        }
        Err("mouse belum kembali ke mode hardware; coba lagi sebentar".into())
    }

    fn b_apply(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let m = self.bmouse.ok_or("model mouse belum dikenali")?;
        let (raw, cur) = self.b_read_into_state(cx).map_err(|e| format!("baca setting gagal: {e}"))?;
        let caps = self.caps();
        check_settings(caps, caps.dpi_max, &for_check(&new), &for_check(&cur))?;
        let dpi_change = new.dpi[0] != cur.dpi[0];
        let changed = |k: &str| new.extras.get(k).filter(|v| cur.extras.get(k) != Some(v)).copied();
        if !dpi_change && new.extras.iter().all(|(k, v)| cur.extras.get(k) == Some(v)) {
            return Ok(());
        }
        if self.receiver {
            return Err("lewat receiver mouse Corsair hanya dibaca; colok kabelnya untuk mengubah".into());
        }
        if raw.mode != 1 {
            return Err("mouse Corsair sedang di mode software (iCUE?); tutup iCUE dulu".into());
        }
        if dpi_change && !m.write_dpi {
            return Err("DPI mouse ini hanya dibaca (kembali ke stage onboard); atur stage-nya di iCUE".into());
        }
        let s = self.slot;
        let mut frames = Vec::new();
        let mut undo = Vec::new();
        if dpi_change {
            frames.push(b_set_dpi(s, false, new.dpi[0]));
            frames.push(b_set_dpi(s, true, new.dpi[0]));
            undo.push(b_set_dpi(s, false, raw.x));
            undo.push(b_set_dpi(s, true, raw.y));
        }
        if let Some(v) = changed("lod") {
            frames.push(b_set_lift(s, v as u8));
            undo.extend(raw.lift.filter(|l| (2..=4).contains(l)).map(|l| b_set_lift(s, l as u8)));
        }
        if let Some(v) = changed("angle_snap") {
            frames.push(b_set_snap(s, v == 1));
            undo.extend(raw.snap.filter(|v| *v <= 1).map(|v| b_set_snap(s, v == 1)));
        }
        let mut bright = None;
        if let Some(v) = changed("brightness") {
            bright = Some((v as u8, raw.bright.filter(|b| matches!(b, 0 | 330 | 660 | 1000)).map(|b| (b / 10) as u8)));
        }
        let mut sent = Ok(());
        for f in &frames {
            sent = self.b_set_checked(f);
            if sent.is_err() {
                break;
            }
        }
        if sent.is_ok() {
            if let Some((v, _)) = bright {
                sent = self.b_write_brightness(m, v);
            }
        }
        let after = self.b_raw().map(|r| Self::b_settings(&r));
        if sent.is_ok() && after.as_ref().is_ok_and(|got| b_matches(&new, got, dpi_change)) {
            if let Ok(got) = after {
                cx.update(|st| st.settings = Some(got));
            }
            return Ok(());
        }
        for f in undo.iter().rev() {
            let _ = self.b_set_checked(f);
        }
        if let Some((_, Some(old))) = bright {
            let _ = self.b_write_brightness(m, old);
        }
        let _ = self.b_read_into_state(cx);
        sent?;
        Err("mouse tidak menyimpan semua setting (dibaca ulang berbeda), dikembalikan".into())
    }

    fn b_write_brightness(&mut self, m: &BMouse, percent: u8) -> Result<(), String> {
        let s = self.slot;
        match m.bright {
            1 => self.b_set_checked(&b_set_brightness(s, percent)),
            2 => {
                // hardware mode refuses SETs on this mouse: software mode only around the write, then back
                self.b_set_checked(&b_set_mode(s, 2))?;
                let w = self.b_set_checked(&b_set_brightness(s, percent));
                let back = self.b_hardware_mode();
                w.and(back)
            }
            _ => Err("kecerahan tidak bisa diubah di mouse ini".into()),
        }
    }

    fn b_read_all(&mut self, cx: &Ctx) {
        let s = self.slot;
        let Ok(fw) = self.b_exchange(&b_get(s, 0x13)) else { return cx.update(|st| st.responding = false) };
        let v = format!("{}.{}.{}", fw[3], fw[4], le16(fw[5], fw[6]));
        let name = self.bmouse.map_or("Corsair (model belum dikenal)", |m| m.name);
        let bat = self.b_battery();
        if self.caps().settings {
            if let Err(e) = self.b_read_into_state(cx) {
                return cx.update(|st| {
                    st.responding = false;
                    st.error = Some(format!("baca setting gagal: {e}"));
                });
            }
        } else {
            cx.update(|st| st.responding = true);
        }
        let max = self.caps().dpi_max;
        cx.update(|st| {
            st.firmware = Some(Firmware { name: format!("{name} v{v}"), receiver: String::new(), mouse: v.clone(), model: name.into(), max_dpi: max });
            if bat.is_some() {
                st.battery = bat;
            }
            st.error = None;
        });
    }

    fn b_connect(&mut self, cx: &Ctx) -> Connect {
        let ids = hid::present_ids();
        let mut cands: Vec<u16> = BRAGI_IDS.iter().map(|i| i.1).filter(|p| ids.contains(&(VID, *p))).collect();
        for p in super::unlisted(VID, PAGE_BRAGI) {
            if is_mouse(p) && !cands.contains(&p) {
                cands.push(p);
            }
        }
        if cands.is_empty() {
            return Connect::Absent;
        }
        let (mut last_err, mut note) = (None, None);
        for pid in cands {
            // the collection of this device that takes output reports (the receiver's other 0xFF42 one is input only)
            let Some(path) = hid::collections(VID, pid).into_iter().find(|(_, c)| c.page == PAGE_BRAGI && c.out_len > 1).map(|(p, _)| p) else {
                continue;
            };
            match hid::Device::open(&path) {
                Ok(d) => self.dev = Some(d),
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            }
            let receiver = RECEIVERS.contains(&pid);
            self.receiver = receiver;
            self.slot = 0;
            if receiver {
                match self.b_slot() {
                    Some(s) => self.slot = s,
                    None => {
                        self.release();
                        note = Some("Receiver Corsair terdeteksi, tapi belum ada mouse yang tersambung (gerakkan mouse-nya)".to_string());
                        continue;
                    }
                }
            }
            let Ok(mp) = self.b_value(self.slot, 0x12) else {
                self.release();
                note = Some("Mouse Corsair terdeteksi, tapi tidak menjawab (tidur? gerakkan mouse-nya)".to_string());
                continue;
            };
            let known = BMICE.iter().find(|m| m.pid == mp as u16);
            // an unknown device must at least look like a mouse (it answers the live DPI read); a keyboard does not
            if known.is_none() && self.b_value(self.slot, 0x21).is_err() {
                // keyboard, headset...: released silently, no permanent error for their owners
                self.release();
                continue;
            }
            self.pid = pid;
            self.bmouse = known;
            self.unknown = known.is_none();
            self.present = self.scan();
            let battery = self.caps().battery;
            cx.update(|s| {
                s.limits = None;
                s.connected = true;
                s.responding = false;
                s.cable = !receiver;
                s.mode = Some(if receiver { MODE_DONGLE } else { MODE_CABLE }.into());
                s.error = None;
                s.battery_none = !battery;
            });
            return Connect::Ok;
        }
        if let Some(e) = last_err {
            cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
            return Connect::Failed;
        }
        if let Some(n) = note {
            cx.update(|s| s.error = Some(n));
        }
        Connect::Absent
    }
}

struct BRaw {
    x: u16,
    y: u16,
    mode: u8,
    lift: Option<u32>,
    snap: Option<u32>,
    bright: Option<u32>,
}

fn old_slots_rgb(old: &LState, last: Option<u8>) -> [u8; 3] {
    last.map_or([0x00, 0xBF, 0xFF], |s| old.stages[s as usize].2)
}

fn is_mouse(pid: u16) -> bool {
    hid::collections(VID, pid).iter().any(|(_, c)| c.page == 1 && c.usage == 2)
}

/// `new` with "keep" made checkable.
fn for_check(new: &Settings) -> Settings {
    let mut c = new.clone();
    if c.active_stage == KEEP {
        c.active_stage = 1;
    }
    c
}

fn l_matches(new: &Settings, got: &Settings) -> bool {
    let n = new.dpi_count as usize;
    got.dpi_count == new.dpi_count
        && got.dpi[..n] == new.dpi[..n]
        && (new.active_stage == KEEP || new.active_stage == got.active_stage)
        && new.extras.iter().all(|(k, v)| got.extras.get(k).is_none_or(|g| g == v))
}

fn b_matches(new: &Settings, got: &Settings, dpi: bool) -> bool {
    (!dpi || new.dpi[0] == got.dpi[0]) && new.extras.iter().all(|(k, v)| got.extras.get(k).is_none_or(|g| g == v))
}

impl Driver for Corsair {
    fn caps(&self) -> &'static Caps {
        match self.proto {
            Proto::Legacy => match (self.lmodel, self.unknown) {
                (Some(m), _) => m.caps,
                (None, true) => &L_BASIC,
                (None, false) => &L_NIGHTSWORD,
            },
            Proto::Bragi => match (self.bmouse, self.unknown) {
                (Some(m), _) => m.caps,
                (None, true) => &B_READONLY,
                (None, false) => &B_SCIMITAR,
            },
        }
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        self.lmodel = None;
        self.bmouse = None;
        self.unknown = false;
        match self.proto {
            Proto::Legacy => self.l_connect(cx),
            Proto::Bragi => self.b_connect(cx),
        }
    }

    fn is_open(&self) -> bool {
        self.dev.is_some() || self.sim.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.proto {
            Proto::Legacy => self.l_read_all(cx),
            Proto::Bragi => self.b_read_all(cx),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        match self.proto {
            Proto::Legacy => None,
            Proto::Bragi => self.b_battery(),
        }
    }

    fn family(&self) -> &'static [(u16, u16)] {
        if self.proto == Proto::Legacy { &[(VID, PAGE_LEGACY)] } else { &[(VID, PAGE_BRAGI)] }
    }

    fn model_known(&self) -> bool {
        !self.unknown
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if !self.caps().settings {
            return Ok(None);
        }
        let r = match self.proto {
            Proto::Legacy => self.l_read_into_state(cx).map(|(_, s)| s),
            Proto::Bragi => self.b_read_into_state(cx).map(|(_, s)| s),
        };
        r.map(Some).map_err(|e| format!("baca setting gagal: {e}"))
    }

    fn pump(&mut self, cx: &Ctx) {
        // nothing is expected from the mouse on its own; keep the input queue empty (Bragi only)
        if self.proto != Proto::Bragi || self.sim.is_some() {
            return;
        }
        let mut buf = [0u8; 513];
        let Some(dev) = self.dev.as_mut() else { return };
        loop {
            match dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(_) => {}
                Err(e) => return self.drop_device(cx, format!("koneksi terputus: {e}")),
            }
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        if !self.caps().settings {
            return Err("Mouse ini hanya dibaca oleh Wispmouse (belum ada penulisan yang terbukti).".into());
        }
        match self.proto {
            Proto::Legacy => self.l_apply(cx, new),
            Proto::Bragi => self.b_apply(cx, new),
        }
    }
}

// ---------- tests ----------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::State;
    use std::sync::{Arc, Mutex};

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }
    fn padded(s: &str, n: usize) -> Vec<u8> {
        let mut v = hex(s);
        v.resize(n, 0);
        v
    }
    fn ctx() -> (Ctx, Arc<Mutex<State>>) {
        let shared = Arc::new(Mutex::new(State::default()));
        (Ctx { shared: shared.clone(), on_event: Box::new(|_, _| {}) }, shared)
    }

    /// A legacy mouse in memory (NIGHTSWORD factory profile from the capture, stage 1 active).
    struct LSim {
        mask: u8,
        cur: u8,
        stages: [(u16, u16, [u8; 3]); 6],
        lift: u8,
        snap: u8,
        sent: Vec<Vec<u8>>,
        /// Ignores stage writes (a mouse that does not keep them).
        deaf: bool,
    }
    impl LSim {
        fn new() -> LSim {
            let c = [0x00, 0xBF, 0xFF];
            LSim {
                mask: 0x0F,
                cur: 1,
                stages: [(800, 800, [0xFF, 0xFF, 0]), (1500, 1500, c), (3000, 3000, c), (6000, 6000, c), (0, 0, [0; 3]), (0, 0, [0; 3])],
                lift: 5,
                snap: 0,
                sent: Vec::new(),
                deaf: false,
            }
        }
        fn answer(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
            let mut r = f.to_vec();
            if f[0] == 0x0E {
                match f[2] {
                    0 => r[8..17].copy_from_slice(&hex("41 03 08 03 1C 1B 5C 1B 01")),
                    5 => r[4] = self.mask,
                    2 => {
                        r[4] = self.cur;
                        let s = self.stages[self.cur as usize];
                        r[5..9].copy_from_slice(&[(s.0 >> 8) as u8, s.0 as u8, (s.1 >> 8) as u8, s.1 as u8]);
                    }
                    3 => r[4] = self.lift,
                    4 => r[4] = self.snap,
                    d => {
                        let s = self.stages[(d & 7) as usize];
                        r[5..12].copy_from_slice(&[(s.0 >> 8) as u8, s.0 as u8, (s.1 >> 8) as u8, s.1 as u8, s.2[0], s.2[1], s.2[2]]);
                    }
                }
                return Ok(r);
            }
            self.sent.push(f.to_vec());
            match f[2] {
                2 => self.cur = f[4],
                3 => self.lift = f[4],
                4 => self.snap = f[4],
                5 => self.mask = f[4],
                d if !self.deaf => {
                    let s = (d & 7) as usize;
                    // a stage that is not enabled ignores the write (hardware behaviour)
                    if self.mask >> s & 1 == 1 {
                        self.stages[s] = (le16(f[5], f[6]), le16(f[7], f[8]), [f[9], f[10], f[11]]);
                    }
                }
                _ => {}
            }
            Ok(Vec::new())
        }
    }

    fn legacy(sim: &Arc<Mutex<LSim>>, pid: u16) -> Corsair {
        let mut d = Corsair::new(&LEGACY);
        d.lmodel = LMODELS.iter().find(|m| m.pid == pid);
        d.unknown = d.lmodel.is_none();
        let s = sim.clone();
        d.sim = Some(Box::new(move |f| s.lock().unwrap().answer(f)));
        d
    }

    #[test]
    fn legacy_frames_match_the_captures() {
        assert_eq!(l_ident(), padded("0e 01 00", 64));
        assert_eq!(l_get(5), padded("0e 13 05 00", 64));
        assert_eq!(l_get(0xD1), padded("0e 13 d1 00", 64));
        // stage 2 to 800 (x = y, colour kept), little-endian: write 20 03 stores 800
        assert_eq!(l_set_dpi(2, 800, 800, [0, 0xBF, 0xFF]), padded("07 13 d2 00 00 20 03 20 03 00 bf ff", 64));
        // separate axes set the flag
        assert_eq!(l_set_dpi(1, 800, 1600, [1, 2, 3])[4], 1);
        assert_eq!(l_set_stage(2), padded("07 13 02 00 02", 64));
        assert_eq!(l_set_mask(0x0F), padded("07 13 05 00 0f", 64));
        assert_eq!(l_set_lift(3), padded("07 13 03 00 03", 64));
        assert_eq!(l_set_snap(true), padded("07 13 04 00 01", 64));
        // the replies of the capture decode: factory d1 = 1500 (05 dc), colour 00 bf ff
        let d1 = padded("0e 13 d1 00 00 05 dc 05 dc 00 bf ff", 64);
        assert_eq!(be16(d1[5], d1[6]), 1500);
        assert_eq!(&d1[9..12], &[0, 0xBF, 0xFF]);
        let id = padded("0e 01 00 00 01 01 00 01 41 03 08 03 1c 1b 5c 1b 01", 64);
        assert_eq!((le16(id[8], id[9]), le16(id[12], id[13]), le16(id[14], id[15])), (0x0341, VID, 0x1B5C));
        assert_eq!(fw_text(0x0341), "3.41");
        assert_eq!(fw_text(0x0324), "3.24");
    }

    #[test]
    fn legacy_whitelist_refuses_the_rest() {
        let never = [
            l_frame(&[0x07, 0x0A, 0, 0, 1]),                                // polling rate: the mouse re-enumerates
            l_frame(&[0x07, 0x15, 0x01]),                                   // profile id
            l_frame(&[0x07, 0x16, 0, 0, 0x41]),                             // profile name
            l_frame(&[0x07, 0x13, 0x02, 0, 6]),                             // stage 6
            l_frame(&[0x07, 0x13, 0x02, 1, 1]),                             // stored hardware profile (flag 1)
            l_frame(&[0x07, 0x13, 0x05, 0, 0x40]),                          // mask beyond 6 slots
            l_frame(&[0x07, 0x13, 0x03, 0, 0]),                             // lift 0
            l_frame(&[0x07, 0x13, 0x03, 0, 6]),
            l_set_dpi(1, 20000, 20000, [0; 3]),
            l_set_dpi(1, 50, 50, [0; 3]),
            l_frame(&[0x0E, 0x15, 0x01]),
            l_frame(&[0x0E, 0x13, 0x06, 0]),
            l_frame(&[0x07, 0xFF, 0x01]),
            vec![0x0E, 0x01, 0x00],                                        // not 64 bytes
        ];
        for f in never {
            assert!(!l_allowed(&f), "{f:02X?}");
        }
        let mut trailing = l_get(5);
        trailing[20] = 1;
        assert!(!l_allowed(&trailing));
        for f in [l_ident(), l_get(2), l_get(0xD5), l_set_stage(0), l_set_mask(0x3F), l_set_dpi(5, 100, 18000, [1, 2, 3]), l_set_lift(1), l_set_snap(false)] {
            assert!(l_allowed(&f), "{f:02X?}");
        }
    }

    #[test]
    fn legacy_reads_and_applies_with_read_back() {
        let sim = Arc::new(Mutex::new(LSim::new()));
        let mut d = legacy(&sim, 0x1B5C);
        let (cx, shared) = ctx();
        d.read_all(&cx);
        let s = shared.lock().unwrap().settings.clone().unwrap();
        // slots 1..3 of the factory profile (d0 is the Sniper slot)
        assert_eq!((s.dpi_count, s.active_stage, &s.dpi[..3]), (3, 1, &[1500, 3000, 6000][..]));
        assert_eq!(s.extras.get("lod"), Some(&5));
        // change stage 2, the active stage and lift-off
        let mut n = s.clone();
        n.dpi[1] = 2400;
        n.active_stage = 2;
        n.extras.insert("lod".into(), 1);
        n.extras.insert("angle_snap".into(), 1);
        d.apply_settings(&cx, n).unwrap();
        {
            let m = sim.lock().unwrap();
            assert_eq!((m.stages[2].0, m.cur, m.lift, m.snap), (2400, 2, 1, 1));
            // the colour was written back with the DPI
            assert_eq!(m.stages[2].2, [0, 0xBF, 0xFF]);
        }
        // two more stages: the mask first, new slots take their values
        let mut n = shared.lock().unwrap().settings.clone().unwrap();
        n.dpi_count = 5;
        n.dpi[3] = 4000;
        n.dpi[4] = 5000;
        d.apply_settings(&cx, n).unwrap();
        let m = sim.lock().unwrap();
        assert_eq!(m.mask, 0x3F);
        assert_eq!((m.stages[4].0, m.stages[5].0), (4000, 5000));
        // the Sniper slot was never written
        assert!(m.sent.iter().all(|f| f[2] != 0xD0));
        assert_eq!(m.stages[0].0, 800);
    }

    #[test]
    fn legacy_rolls_back_when_the_mouse_does_not_keep_it() {
        let sim = Arc::new(Mutex::new(LSim::new()));
        let mut d = legacy(&sim, 0x1B5C);
        let (cx, shared) = ctx();
        d.read_all(&cx);
        sim.lock().unwrap().deaf = true;
        let mut n = shared.lock().unwrap().settings.clone().unwrap();
        n.dpi[0] = 1000;
        n.extras.insert("lod".into(), 3);
        let e = d.apply_settings(&cx, n).unwrap_err();
        assert!(e.contains("dikembalikan"), "{e}");
        let m = sim.lock().unwrap();
        // the setting that was kept (lift-off) went back to what it was; the stage never changed
        assert_eq!((m.lift, m.stages[1].0), (5, 1500));
    }

    #[test]
    fn legacy_unknown_device_without_dpi_is_not_a_mouse() {
        let sim = Arc::new(Mutex::new(LSim::new()));
        let mut mouse = legacy(&sim, 0x1B99);
        assert!(mouse.l_plausible());
        // a keyboard echoes identify but has no stage mask / DPI
        sim.lock().unwrap().mask = 0;
        assert!(!mouse.l_plausible());
        // a mask without a usable DPI is no mouse either
        sim.lock().unwrap().mask = 0x0F;
        for s in sim.lock().unwrap().stages.iter_mut() {
            s.0 = 0;
            s.1 = 0;
        }
        assert!(!mouse.l_plausible());
    }

    #[test]
    fn legacy_ironclaw_and_unknown_models_have_few_stages() {
        let sim = Arc::new(Mutex::new(LSim::new()));
        let (cx, shared) = ctx();
        let mut d = legacy(&sim, 0x1B5D);
        d.read_all(&cx);
        assert_eq!(d.caps().max_stages, 3);
        let mut n = shared.lock().unwrap().settings.clone().unwrap();
        n.dpi_count = 4;
        assert!(d.apply_settings(&cx, n).is_err());
        // unknown model: basic caps, no extras, never reported as known
        let mut u = legacy(&sim, 0x1B99);
        assert!(!u.model_known());
        let c = u.caps();
        assert!(c.extras.is_empty() && !c.buttons && !c.macros && !c.verified && c.onboard.lighting.is_none() && !c.onboard.save_permanent);
        assert_eq!(c.onboard.profiles, 0);
        u.read_all(&cx);
        assert!(shared.lock().unwrap().settings.as_ref().unwrap().extras.is_empty());
    }

    /// A Bragi mouse in memory: property -> value.
    struct BSim {
        props: BTreeMap<u8, u32>,
        sent: Vec<Vec<u8>>,
        /// Hardware mode (mode 1) refuses SETs other than the mode itself.
        refuse_in_hardware: bool,
        deaf: bool,
    }
    impl BSim {
        fn new(pid: u32) -> BSim {
            let props = [(0x03, 1), (0x12, pid), (0x13, 0x0B_08_07), (0x21, 1000), (0x22, 1000), (0x02, 330), (0x06, 2), (0x07, 0), (0x0F, 780), (0x10, 1)]
                .into_iter()
                .collect();
            BSim { props, sent: Vec::new(), refuse_in_hardware: false, deaf: false }
        }
        fn answer(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
            let (slot, p) = (f[0] & 7, f[2]);
            if f[1] == 2 {
                let v = self.props.get(&p).ok_or("Corsair properti: status 5")?;
                let b = v.to_le_bytes();
                return Ok(vec![slot, 2, 0, b[0], b[1], b[2], b[3]]);
            }
            self.sent.push(f.to_vec());
            if self.refuse_in_hardware && p != 3 && self.props[&3] == 1 {
                return Err("Corsair properti: status 3".into());
            }
            if !self.deaf || p == 3 {
                let v = if p == 3 { f[4] as u32 } else { le16(f[4], f[5]) as u32 };
                self.props.insert(p, v);
            }
            Ok(vec![slot, 1, 0])
        }
    }

    fn bragi(sim: &Arc<Mutex<BSim>>, pid: u16) -> Corsair {
        let mut d = Corsair::new(&BRAGI);
        d.bmouse = BMICE.iter().find(|m| m.pid == pid);
        d.unknown = d.bmouse.is_none();
        let s = sim.clone();
        d.sim = Some(Box::new(move |f| s.lock().unwrap().answer(f)));
        d
    }

    #[test]
    fn bragi_frames_match_the_captures() {
        // IRONCLAW WIRELESS through a receiver: slot 1, DPI X/Y SETs (ticket-0159 capture), padded to 64
        assert_eq!(b_set_dpi(1, false, 0x056F), hex("09 01 21 00 6f 05"));
        assert_eq!(b_set_dpi(1, true, 0x05C5), hex("09 01 22 00 c5 05"));
        // SCIMITAR RGB ELITE (cable): DPI 1500, brightness 33 %, angle snapping on, GETs
        assert_eq!(b_set_dpi(0, false, 1500), hex("08 01 21 00 dc 05"));
        assert_eq!(b_set_brightness(0, 33), hex("08 01 02 00 4a 01"));
        assert_eq!(b_set_snap(0, true), hex("08 01 07 00 01 00"));
        assert_eq!(b_set_mode(0, 2), hex("08 01 03 00 02 00"));
        assert_eq!(b_get(0, 0x12), hex("08 02 12 00"));
        assert_eq!(b_set_lift(0, 3), hex("08 01 06 00 03 00"));
        // replies of the captures: product id 0x1be3, firmware 1.2.21
        let r = hex("00 02 00 e3 1b");
        assert_eq!(le16(r[3], r[4]), 0x1BE3);
        let r = hex("00 02 00 01 02 15");
        assert_eq!((r[3], r[4], r[5]), (1, 2, 0x15));
    }

    #[test]
    fn bragi_whitelist_refuses_the_rest() {
        let never = [
            hex("08 01 01 00 03"),                 // polling rate: the mouse re-enumerates
            hex("08 01 4f 00 02"),                 // stage select (not offered)
            hex("08 0d 01 07 00"),                 // open handle
            hex("08 06 01 04 00 00 00 01 02 03 04"), // write handle
            hex("08 05 01 01"),                    // close handle
            hex("08 01 03 00 03 00"),              // mode 3
            hex("08 01 06 00 05 00"),              // lift 5 (status 1 on this family)
            hex("08 01 06 00 01 00"),
            hex("08 01 02 00 e8 03 00"),
            hex("08 01 02 00 64 00"),              // brightness 10 % (not a 0/33/66/100 step)
            hex("08 01 21 00 63 00"),              // DPI 99
            hex("08 01 21 00 d1 46"),              // DPI 18001
            hex("08 01 07 00 02 00"),
            hex("08 02 4f 00 00"),                 // GET with extra bytes
            hex("10 02 12 00"),                    // not a request byte
            hex("08 03 12 00"),
        ];
        for f in never {
            assert!(!b_allowed(&f), "{f:02X?}");
        }
        for f in [b_get(7, 0x36), b_get(0, 0x21), b_set_dpi(0, false, 100), b_set_dpi(7, true, 18000), b_set_brightness(0, 0), b_set_brightness(0, 100), b_set_mode(1, 1), b_set_lift(0, 2), b_set_lift(0, 4), b_set_snap(0, false)] {
            assert!(b_allowed(&f), "{f:02X?}");
        }
    }

    #[test]
    fn bragi_scimitar_writes_live_dpi_and_extras() {
        let sim = Arc::new(Mutex::new(BSim::new(0x1BE3)));
        let mut d = bragi(&sim, 0x1BE3);
        let (cx, shared) = ctx();
        d.read_all(&cx);
        let s = shared.lock().unwrap().settings.clone().unwrap();
        assert_eq!((s.dpi[0], s.extras.get("lod"), s.extras.get("brightness"), s.extras.get("angle_snap")), (1000, Some(&2), Some(&33), Some(&0)));
        assert_eq!(shared.lock().unwrap().firmware.as_ref().unwrap().mouse, "7.8.11");
        let mut n = s.clone();
        n.dpi[0] = 1500;
        n.extras.insert("lod".into(), 4);
        n.extras.insert("angle_snap".into(), 1);
        n.extras.insert("brightness".into(), 66);
        d.apply_settings(&cx, n).unwrap();
        let m = sim.lock().unwrap();
        assert_eq!((m.props[&0x21], m.props[&0x22], m.props[&6], m.props[&7], m.props[&2], m.props[&3]), (1500, 1500, 4, 1, 660, 1));
    }

    #[test]
    fn bragi_refuses_software_mode_and_rolls_back() {
        let sim = Arc::new(Mutex::new(BSim::new(0x1BE3)));
        let mut d = bragi(&sim, 0x1BE3);
        let (cx, shared) = ctx();
        d.read_all(&cx);
        let mut n = shared.lock().unwrap().settings.clone().unwrap();
        n.dpi[0] = 2000;
        sim.lock().unwrap().props.insert(3, 2); // iCUE has it in software mode
        assert!(d.apply_settings(&cx, n.clone()).unwrap_err().contains("software"));
        assert!(sim.lock().unwrap().sent.is_empty());
        sim.lock().unwrap().props.insert(3, 1);
        // a mouse that acks but keeps nothing: put back (nothing changed) and report
        sim.lock().unwrap().deaf = true;
        assert!(d.apply_settings(&cx, n).unwrap_err().contains("dikembalikan"));
        assert_eq!(sim.lock().unwrap().props[&0x21], 1000);
    }

    #[test]
    fn bragi_ironclaw_brightness_goes_through_software_mode_and_back() {
        let sim = Arc::new(Mutex::new(BSim::new(0x1B4C)));
        sim.lock().unwrap().refuse_in_hardware = true;
        let mut d = bragi(&sim, 0x1B4C);
        let (cx, shared) = ctx();
        d.read_all(&cx);
        let mut n = shared.lock().unwrap().settings.clone().unwrap();
        // live DPI is read only on this mouse
        n.dpi[0] = 1200;
        assert!(d.apply_settings(&cx, n.clone()).unwrap_err().contains("hanya dibaca"));
        n.dpi[0] = 1000;
        n.extras.insert("brightness".into(), 100);
        d.apply_settings(&cx, n.clone()).unwrap();
        let m = sim.lock().unwrap();
        assert_eq!((m.props[&2], m.props[&3]), (1000, 1));
        // mode 2, brightness, mode 1: in that order
        let order: Vec<u8> = m.sent.iter().map(|f| f[2]).collect();
        assert_eq!(order, [3, 2, 3]);
        drop(m);
        // through a receiver every write is refused
        d.receiver = true;
        n.extras.insert("brightness".into(), 33);
        assert!(d.apply_settings(&cx, n).unwrap_err().contains("receiver"));
    }

    #[test]
    fn bragi_se_and_unknown_models_are_read_only() {
        let sim = Arc::new(Mutex::new(BSim::new(0x2B22)));
        let (cx, shared) = ctx();
        let mut d = bragi(&sim, 0x2B22);
        d.read_all(&cx);
        assert!(!d.caps().settings && d.caps().battery);
        let st = shared.lock().unwrap().clone();
        assert!(st.settings.is_none() && st.responding && st.battery.as_ref().unwrap().percent == Some(78));
        assert!(d.apply_settings(&cx, crate::protocol::DEFAULT_SETTINGS).is_err());
        let u = bragi(&sim, 0x1234);
        assert!(!u.model_known() && !u.caps().settings && u.caps().extras.is_empty() && !u.caps().buttons);
        assert!(sim.lock().unwrap().sent.is_empty());
    }

    #[test]
    fn caps_are_safe_and_family_is_ours() {
        for d in [Corsair::new(&LEGACY), Corsair::new(&BRAGI)] {
            let c = d.caps();
            assert!(!c.verified && !c.buttons && !c.macros && !c.reset && !c.onboard.save_permanent && c.rates_hz.is_empty());
            assert!(c.onboard.lighting.is_none() && c.onboard.profiles == 0 && c.usb_ids.iter().all(|i| i.0 == VID));
            assert_eq!(d.family().len(), 1);
            assert!(d.model_known());
        }
        assert_eq!(Corsair::new(&LEGACY).family(), &[(VID, 0xFFC2)]);
        assert_eq!(Corsair::new(&BRAGI).family(), &[(VID, 0xFF42)]);
        // legacy and Bragi never share an id
        assert!(LEGACY_IDS.iter().all(|i| !BRAGI_IDS.contains(i)));
        for m in &LMODELS {
            assert!(LEGACY_IDS.contains(&(VID, m.pid)));
        }
        for m in &BMICE {
            assert!(BRAGI_IDS.contains(&(VID, m.pid)));
        }
    }

    /// Behind the code that talks to Windows, which leaves the zero in front of these reports out of its count.
    #[test]
    fn legacy_answers_through_windows() {
        let (mut s, mut reply) = (LSim::new(), vec![0u8; 64]);
        let _m = crate::replay::feature_mouse(VID, 0x1B5C, "", &[crate::replay::col(PAGE_LEGACY, USAGE_LEGACY, 0, 0, 65)], move |f| {
            if let Some(f) = f {
                reply = Some(s.answer(f).unwrap()).filter(|r| !r.is_empty()).unwrap_or(vec![0; 64]);
            }
            reply.clone()
        });
        let (was, now) = crate::replay::whole_app(|s| s.dpi[0] = 900);
        assert_eq!((was.settings.unwrap().dpi[0], was.unknown_model), (1500, false));
        assert_eq!(now.settings.unwrap().dpi[0], 900);
    }

    /// The reports of a Bragi mouse are 64 bytes, on some receivers up to 1024: with the zero in front in both cases.
    #[test]
    fn bragi_answers_through_windows() {
        for len in [65u16, 1025] {
            let mut s = BSim::new(0x1BE3);
            let _m = crate::replay::made(VID, 0x1BE3, &[crate::replay::col(PAGE_BRAGI, 1, len, len, 0)], move |_, f| {
                assert_eq!((f[0], f.len()), (0, len as usize));
                let mut r = s.answer(&f[1..]).unwrap_or(vec![f[1] & 7, f[2], 5]);
                r.insert(0, 0);
                r.resize(len as usize, 0);
                vec![r]
            });
            let (was, now) = crate::replay::whole_app(|s| s.dpi[0] = 900);
            assert_eq!((was.settings.unwrap().dpi[0], was.unknown_model), (1000, false), "{len}");
            assert_eq!(now.settings.unwrap().dpi[0], 900, "{len}");
        }
    }
}
