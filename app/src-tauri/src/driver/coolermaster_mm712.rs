// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/coolermaster/mm712.ts, src/drivers/coolermaster/mm712-hid.ts
//! Cooler Master MM712 (hybrid wireless): cable 2516:0169, 2.4 GHz dongle 2516:01B7. Its own protocol, unrelated to
//! the MM711 one (driver::coolermaster): vendor collection FF0A / 0001, report ID 0, 64-byte reports on the cable and
//! 32-byte reports through the dongle. (The cable-only MM712 2516:01DF speaks the MM711 protocol, not this one.)
//!
//! OpenMouse built the codec from the USB captures of github.com/syntactic-spice/coolermaster-usb-protocol (dongle and
//! cable); its tests hold those captured bytes. Details and sources: docs/coolermaster-protocol.md.
//!
//! - Requests are `CMD 81 SUB args`, zero padded; the reply is CMD + 1. Status `46 81 00` (battery, charging, cable,
//!   profile, active slot; the mouse also sends these on its own), profile `44 81 02` read / `44 81 01 p` switch,
//!   debounce `5C 81 01` / `5C 81 02 ms` (1..6), the 76-byte settings block `4A`: read page by page (`4A 81 01 page`),
//!   written whole (`4A 80|pages 02 data`, then `4A page 02 data`; 61 bytes a page on the cable, 19 through the dongle).
//! - The block: flags [0] (bit 0 angle snapping, bit 1 high lift-off), active slot [1], polling [7] (1..4 = 125..1000
//!   Hz), sleep [12..14] (u16 s, 0x5C10 = never), enabled slots [15] (bits 0..6), 7 x (X u16, Y u16) DPI from [16].
//!   A write is the block as read with the changed fields only; the whitelist compares it with that read.
//! - Writes are live until power off or a profile switch. Commit `54 81 01` stores the live settings of the active
//!   profile: sent only from "Simpan permanen di mouse" (`save_to_mouse`), never by an apply.
//! - Every write is read back; on a mismatch the old block / debounce goes back. When the profile button was pressed
//!   during a change, the old and then the new profile are selected again, which reloads it as stored.
//! - Never sent: buttons (`48`), lighting (`4C`), macros, the PC sleep / power-off button codes, firmware, pairing.
//! - The dongle has two identical FF0A collections; only the read-only status request goes to them, and the one that
//!   answers is used.
//! - Family: an unlisted 2516 mouse with this collection is identified by the status request and opened only when the
//!   reply fits. It gets basic caps (DPI, polling, lift-off, battery).

use std::collections::BTreeMap;
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Onboard, CONFIG_DIR, OTHER_PROFILE, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x2516;
pub const PAGE: u16 = 0xFF0A;
const USAGE: u16 = 0x0001;
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";
/// OpenMouse waits up to 1 s for an answer.
const REPLY_WAIT: Duration = Duration::from_millis(1000);
const GAP: Duration = Duration::from_millis(5);
const REFRESH_EVERY: Duration = Duration::from_secs(30);

const PROFILE: u8 = 0x44;
const STATUS: u8 = 0x46;
const PERF: u8 = 0x4A;
const COMMIT: u8 = 0x54;
const DEBOUNCE: u8 = 0x5C;
const SINGLE: u8 = 0x81;
const SUB_READ: u8 = 0x01;
const SUB_WRITE: u8 = 0x02;
/// Profile: `44 81 01 p` switches, `44 81 02` reads.
const PROFILE_SET: u8 = 0x01;
const PROFILE_READ: u8 = 0x02;

pub const BLOCK: usize = 76;
pub const MAX_STAGES: usize = 7;
const P_FLAGS: usize = 0;
const P_ACTIVE: usize = 1;
const P_RATE: usize = 7;
const P_SLEEP: usize = 12;
const P_MASK: usize = 15;
const P_DPI: usize = 16;
const FLAG_SNAP: u8 = 0x01;
const FLAG_HIGH_LOD: u8 = 0x02;
pub const SLEEP_NEVER: u16 = 0x5C10;
const SLEEP_OPTS: [u16; 6] = [60, 120, 180, 300, 600, 900];
const PROFILES: u8 = 5;
const DPI_MIN: u16 = 100;
/// The firmware's ceiling and the top of MasterPlus+'s range (OpenMouse).
const DPI_MAX: u16 = 38000;
const DPI_STEP: u16 = 50;

/// (PID, dongle, name); the cable first, it is reached directly while the dongle is plugged in too.
pub const IDS: &[(u16, bool, &str)] = &[(0x0169, false, "MM712"), (0x01B7, true, "MM712")];

const LOD: &[(u16, &str)] = &[(0, "Rendah"), (1, "Tinggi")];
#[rustfmt::skip]
const SLEEP: &[(u16, &str)] = &[
    (60, "1 mnt"), (120, "2 mnt"), (180, "3 mnt"), (300, "5 mnt"), (600, "10 mnt"), (900, "15 mnt"), (SLEEP_NEVER, "Tidak pernah"),
];
static EXTRAS: [Extra; 3] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "sleep", label: "Tidur setelah", options: SLEEP },
];
static BASIC_EXTRAS: [Extra; 1] = [Extra { key: "lod", label: "Lift-off distance", options: LOD }];

const ONBOARD: Onboard =
    Onboard { stages_editable: true, settings_volatile: true, save_permanent: true, profiles: PROFILES, ..super::NO_ONBOARD };
const BASIC_ONBOARD: Onboard = Onboard { settings_volatile: true, ..super::NO_ONBOARD };

pub static CAPS: Caps = Caps {
    id: "coolermaster-mm712",
    name: "Cooler Master MM712",
    models: &["Cooler Master MM712"],
    verified: false,
    settings: true,
    dpi_min: DPI_MIN,
    dpi_max: DPI_MAX,
    dpi_step: DPI_STEP,
    rates_hz: &[125, 250, 500, 1000],
    debounce_max: 6,
    debounce_opts: &[1, 2, 3, 4, 5, 6],
    dpi_ranges: &[],
    max_stages: MAX_STAGES as u8,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: true,
    extras: &EXTRAS,
    reset: false,
    onboard: ONBOARD,
    official_app: Some("MasterPlus+"),
    official_msg: "App resmi mouse sedang terbuka",
    // OpenMouse names the app, not its process
    official_exe: None,
    usb_ids: &[(VID, 0x0169), (VID, 0x01B7)],
};

/// An unlisted mouse that answers this protocol's status: DPI 100..16000 in 100s (inside the MM712's range), polling,
/// lift-off, battery. Stage count, debounce, sleep, angle snapping, profiles and the commit stay off.
pub static CAPS_BASIC: Caps = Caps {
    name: "Cooler Master (model belum dikenal)",
    dpi_max: 16000,
    dpi_step: 100,
    debounce_max: 0,
    debounce_opts: &[],
    extras: &BASIC_EXTRAS,
    onboard: BASIC_ONBOARD,
    usb_ids: &[],
    ..CAPS
};

// ---------- frames (report-size bytes after report ID 0) ----------

/// Block bytes one page carries at offset 3.
pub fn page_size(size: usize) -> Option<usize> {
    match size {
        32 => Some(19),
        64 => Some(61),
        _ => None,
    }
}

pub fn pages(size: usize) -> usize {
    page_size(size).map_or(0, |p| BLOCK.div_ceil(p))
}

/// `CMD 81 SUB args`, zero padded to the report size.
pub fn req(size: usize, cmd: u8, sub: u8, args: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; size];
    f[..3].copy_from_slice(&[cmd, SINGLE, sub]);
    f[3..3 + args.len()].copy_from_slice(args);
    f
}

pub fn status_req(size: usize) -> Vec<u8> {
    req(size, STATUS, 0, &[])
}

pub fn read_page(size: usize, page: u8) -> Vec<u8> {
    req(size, PERF, SUB_READ, &[page])
}

/// The whole block as write reports: `4A 80|pages 02 data`, then `4A page 02 data`.
pub fn write_pages(size: usize, block: &[u8]) -> Vec<Vec<u8>> {
    let Some(ps) = page_size(size) else { return Vec::new() };
    let n = block.len().div_ceil(ps);
    (0..n)
        .map(|page| {
            let mut f = vec![0u8; size];
            f[..3].copy_from_slice(&[PERF, if page == 0 { 0x80 | n as u8 } else { page as u8 }, SUB_WRITE]);
            let data = &block[page * ps..((page + 1) * ps).min(block.len())];
            f[3..3 + data.len()].copy_from_slice(data);
            f
        })
        .collect()
}

/// The report-size payload of an input report (report ID 0 in front, as Windows delivers it), or the payload itself.
pub fn payload(r: &[u8], size: usize) -> Option<&[u8]> {
    match r.len() {
        n if n > size && r[0] == 0 => Some(&r[1..=size]),
        n if n == size => Some(r),
        _ => None,
    }
}

/// `rep` answers `q`: command + 1, same sub; a page read by its page (page 0 carries 0x80 | count); a status by `81`.
/// The mouse sends status reports on its own between replies, so this is strict.
pub fn is_reply(q: &[u8], r: &[u8]) -> bool {
    if r.len() < 4 || r[0] != q[0].wrapping_add(1) {
        return false;
    }
    if q[0] == STATUS {
        return r[1] == SINGLE;
    }
    if r[2] != q[2] {
        return false;
    }
    if q[0] == PERF && q[2] == SUB_READ {
        return if q[3] == 0 { r[1] & 0x80 != 0 } else { r[1] == q[3] };
    }
    r[1] == q[1]
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Status {
    pub battery: u8,
    pub charging: bool,
    pub wireless: bool,
    /// 0-based.
    pub profile: u8,
    /// Active slot (as block [1]).
    pub active: u8,
}

/// `47 81 ..`: battery [10] <= 100, charging [11], wireless [12], profile [13] < 5, active slot [14].
pub fn parse_status(p: &[u8]) -> Option<Status> {
    let ok = p.len() >= 18 && p[0] == STATUS + 1 && p[1] == SINGLE && p[10] <= 100 && p[13] < PROFILES;
    ok.then(|| Status { battery: p[10], charging: p[11] == 1, wireless: p[12] == 1, profile: p[13], active: p[14] })
}

// ---------- the settings block ----------

/// A block this codec understands: polling 1..4, active slot 0..6 (OpenMouse refuses to edit anything else).
pub fn block_valid(b: &[u8]) -> bool {
    b.len() == BLOCK && (1..=4).contains(&b[P_RATE]) && (b[P_ACTIVE] as usize) < MAX_STAGES
}

pub fn xy(b: &[u8], slot: usize) -> (u16, u16) {
    let i = P_DPI + slot * 4;
    (u16::from_le_bytes([b[i], b[i + 1]]), u16::from_le_bytes([b[i + 2], b[i + 3]]))
}

fn set_xy(b: &mut [u8], slot: usize, (x, y): (u16, u16)) {
    let i = P_DPI + slot * 4;
    b[i..i + 2].copy_from_slice(&x.to_le_bytes());
    b[i + 2..i + 4].copy_from_slice(&y.to_le_bytes());
}

fn sleep_of(b: &[u8]) -> u16 {
    u16::from_le_bytes([b[P_SLEEP], b[P_SLEEP + 1]])
}

/// Slots the DPI button reaches, in order; the active one always counts.
pub fn enabled(b: &[u8]) -> Vec<usize> {
    (0..MAX_STAGES).filter(|&s| b[P_MASK] & (1 << s) != 0 || s == b[P_ACTIVE] as usize).collect()
}

/// Enabled slots first, then the others: the order new stages appear in (OpenMouse `mm712StageOrder`).
fn order(b: &[u8]) -> Vec<usize> {
    let en = enabled(b);
    let hidden = (0..MAX_STAGES).filter(|s| !en.contains(s));
    en.iter().copied().chain(hidden).collect()
}

fn dpi_ok(v: u16) -> bool {
    (DPI_MIN..=DPI_MAX).contains(&v) && v % DPI_STEP == 0
}

/// Settings as the block holds them (visible stages = enabled slots); extras only where `caps` has them.
pub fn settings_of(b: &[u8], debounce: u8, caps: &Caps) -> Settings {
    let en = enabled(b);
    let mut dpi = [0u16; STAGES];
    for (d, s) in dpi.iter_mut().zip(&en) {
        *d = xy(b, *s).0;
    }
    let mut extras = BTreeMap::new();
    for x in caps.extras {
        let v = match x.key {
            "lod" => (b[P_FLAGS] & FLAG_HIGH_LOD != 0) as u16,
            "angle_snap" => (b[P_FLAGS] & FLAG_SNAP) as u16,
            "sleep" => sleep_of(b),
            _ => continue,
        };
        if x.accepts(v) {
            extras.insert(x.key.to_string(), v);
        }
    }
    Settings {
        rate_idx: b[P_RATE],
        dpi_count: en.len() as u8,
        active_stage: en.iter().position(|&s| s == b[P_ACTIVE] as usize).map_or(1, |i| i as u8 + 1),
        dpi,
        scroll_reversed: false,
        debounce_ms: if caps.debounce_max > 0 { debounce } else { 0 },
        extras,
    }
}

/// A stage taken into use without a DPI (0) gets what its slot holds (when it is a DPI the mouse takes), else the last.
fn fill_stages(b: &[u8], cur: &Settings, new: &mut Settings) {
    let order = order(b);
    let last = cur.dpi[(cur.dpi_count as usize).clamp(1, STAGES) - 1];
    for i in cur.dpi_count as usize..(new.dpi_count as usize).min(MAX_STAGES) {
        if new.dpi[i] == 0 {
            let x = xy(b, order[i]).0;
            new.dpi[i] = if dpi_ok(x) { x } else { last };
        }
    }
}

fn changed(cur: &Settings, new: &Settings, key: &str) -> Option<u16> {
    new.extras.get(key).filter(|v| cur.extras.get(key) != Some(*v)).copied()
}

/// The block that turns `cur` into `new` (OpenMouse `mm712StageCountUpdate` + `mm712UpdatePerformance`): fewer stages
/// drop the last visible ones; more first move the visible stages to the front, so the new ones come at the end. A
/// changed stage gets X = Y; stored values nobody changed move as they are.
pub fn plan_block(b: &[u8], cur: &Settings, new: &Settings) -> Vec<u8> {
    let mut w = b.to_vec();
    let mut en = enabled(b);
    let count = (new.dpi_count as usize).clamp(1, MAX_STAGES);
    if count < en.len() {
        en.truncate(count);
    } else if count > en.len() {
        for (slot, from) in order(b).into_iter().enumerate() {
            set_xy(&mut w, slot, xy(b, from));
        }
        en = (0..count).collect();
    }
    w[P_MASK] = (w[P_MASK] & 0x80) | en.iter().fold(0u8, |m, s| m | 1 << s);
    for (i, &slot) in en.iter().enumerate() {
        if new.dpi[i] != xy(&w, slot).0 {
            set_xy(&mut w, slot, (new.dpi[i], new.dpi[i]));
        }
    }
    w[P_ACTIVE] = en[(new.active_stage as usize).clamp(1, en.len()) - 1] as u8;
    w[P_RATE] = new.rate_idx;
    if let Some(v) = changed(cur, new, "lod") {
        w[P_FLAGS] = if v == 1 { w[P_FLAGS] | FLAG_HIGH_LOD } else { w[P_FLAGS] & !FLAG_HIGH_LOD };
    }
    if let Some(v) = changed(cur, new, "angle_snap") {
        w[P_FLAGS] = if v == 1 { w[P_FLAGS] | FLAG_SNAP } else { w[P_FLAGS] & !FLAG_SNAP };
    }
    if let Some(v) = changed(cur, new, "sleep") {
        w[P_SLEEP..P_SLEEP + 2].copy_from_slice(&v.to_le_bytes());
    }
    w
}

/// `w` may replace `base`: a block this codec understands, at least one stage, and only the known fields changed (flag
/// bits 0..1, active slot, polling, sleep, stage bits, DPI table). A changed stage holds a DPI the mouse takes or one
/// that was stored in another slot (moved as it is).
pub fn block_ok(w: &[u8], base: &[u8]) -> bool {
    if w.len() != BLOCK || base.len() != BLOCK || !block_valid(w) {
        return false;
    }
    let sleep = sleep_of(w);
    let sleep_ok = sleep == sleep_of(base) || SLEEP_OPTS.contains(&sleep) || sleep == SLEEP_NEVER;
    let stages_ok = (0..MAX_STAGES).all(|s| {
        let v = xy(w, s);
        v == xy(base, s) || (dpi_ok(v.0) && dpi_ok(v.1)) || (0..MAX_STAGES).any(|t| xy(base, t) == v)
    });
    w[P_FLAGS] & !3 == base[P_FLAGS] & !3
        && w[P_MASK] & 0x80 == base[P_MASK] & 0x80
        && w[P_MASK] & 0x7F != 0
        && sleep_ok
        && stages_ok
        && (0..BLOCK).all(|i| matches!(i, P_FLAGS | P_ACTIVE | P_RATE | 12 | 13 | P_MASK | 16..=43) || w[i] == base[i])
}

// ---------- driver ----------

/// One plugged-in PID's FF0A / 0001 collections with 32- or 64-byte reports (descriptors only).
fn candidates(pid: u16) -> Vec<String> {
    hid::collections(VID, pid)
        .into_iter()
        .filter(|(_, c)| c.page == PAGE && c.usage == USAGE && page_size(c.out_len.saturating_sub(1) as usize).is_some())
        .map(|(p, _)| p)
        .collect()
}

fn has_mouse_collection(pid: u16) -> bool {
    hid::collections(VID, pid).iter().any(|(_, c)| c.page == 0x0001 && c.usage == 0x0002)
}

#[derive(Default)]
pub struct Mm712 {
    dev: Option<hid::Device>,
    /// The FF0A collections of the PID in use; the one that answered is `dev`.
    paths: Vec<String>,
    pid: Option<u16>,
    known: bool,
    dongle: bool,
    /// Report size of `dev`: 32 (dongle) or 64 (cable).
    size: usize,
    present: Vec<u16>,
    /// The block as last read, and the profile it belongs to (0-based).
    block: Option<Vec<u8>>,
    profile: Option<u8>,
    /// (block being written, block it replaces): the only block whose pages pass the whitelist.
    pending: Option<(Vec<u8>, Vec<u8>)>,
    /// Set only inside `save_to_mouse`: the commit passes the whitelist then.
    saving: bool,
    next_refresh: Option<Instant>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Mm712 {
    fn opened(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.dev.is_some()
    }

    fn full(&self) -> bool {
        self.pid.is_none() || self.known
    }

    fn scan(&self) -> Vec<u16> {
        hid::pids_of(VID).into_iter().filter(|p| IDS.iter().any(|i| i.0 == *p) || Some(*p) == self.pid).collect()
    }

    /// The only frames sent: reads, the setting writes of a known model, the pages of `pending`, the commit while saving.
    pub fn allowed(&self, f: &[u8]) -> bool {
        let size = self.size;
        if f.len() != size || page_size(size).is_none() {
            return false;
        }
        if [status_req(size), req(size, PROFILE, PROFILE_READ, &[]), req(size, DEBOUNCE, SUB_READ, &[])].iter().any(|r| r == f) {
            return true;
        }
        match f[..4] {
            [PERF, SINGLE, SUB_READ, page] => (page as usize) < pages(size) && f == read_page(size, page),
            [PROFILE, SINGLE, PROFILE_SET, p] => self.full() && p < PROFILES && f == req(size, PROFILE, PROFILE_SET, &[p]),
            [DEBOUNCE, SINGLE, SUB_WRITE, ms] => self.full() && (1..=6).contains(&ms) && f == req(size, DEBOUNCE, SUB_WRITE, &[ms]),
            [COMMIT, SINGLE, 0x01, _] => self.saving && self.full() && f == req(size, COMMIT, 0x01, &[]),
            [PERF, _, SUB_WRITE, _] => self
                .pending
                .as_ref()
                .is_some_and(|(w, base)| block_ok(w, base) && write_pages(size, w).iter().any(|p| p == f)),
            _ => false,
        }
    }

    /// Sends one whitelisted frame and returns the payload of the reply that answers it.
    fn xfer(&mut self, f: &[u8], tries: u32) -> Result<Vec<u8>, String> {
        if !self.allowed(f) {
            return Err(format!("frame {:02X?} tidak ada di whitelist MM712", &f[..f.len().min(6)]));
        }
        let size = self.size;
        #[cfg(test)]
        if let Some(s) = &mut self.sim {
            let r = s.xfer(f)?;
            return payload(&r, size).map(|p| p.to_vec()).ok_or_else(|| "balasan tidak dikenal".into());
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = vec![0u8; size + 1];
        for _ in 0..tries.max(1) {
            sleep(GAP);
            // what came before this frame is not its reply
            while dev.read_timeout(&mut buf, 0)? > 0 {}
            dev.write_report(0, f)?;
            let end = Instant::now() + REPLY_WAIT;
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
                if n == 0 {
                    break;
                }
                if let Some(p) = payload(&buf[..n], size).filter(|p| is_reply(f, p)) {
                    return Ok(p.to_vec());
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn read_status(&mut self, tries: u32) -> Result<Status, String> {
        let r = self.xfer(&status_req(self.size), tries)?;
        parse_status(&r).ok_or_else(|| "status mouse tidak dikenal".into())
    }

    fn read_profile(&mut self) -> Result<u8, String> {
        let r = self.xfer(&req(self.size, PROFILE, PROFILE_READ, &[]), 2)?;
        (r[3] < PROFILES).then_some(r[3]).ok_or_else(|| "profil mouse tidak dikenal".into())
    }

    fn read_debounce(&mut self) -> Result<u8, String> {
        Ok(self.xfer(&req(self.size, DEBOUNCE, SUB_READ, &[]), 2)?[3])
    }

    /// The whole block, page by page; page 0 must announce this report size's page count.
    fn read_block(&mut self) -> Result<Vec<u8>, String> {
        let (size, n) = (self.size, pages(self.size));
        let ps = page_size(size).ok_or("ukuran report tidak dikenal")?;
        let mut out = Vec::with_capacity(n * ps);
        for page in 0..n {
            let r = self.xfer(&read_page(size, page as u8), 2)?;
            if page == 0 && (r[1] & 0x7F) as usize != n {
                return Err("blok setting tidak dikenal".into());
            }
            out.extend_from_slice(r.get(3..3 + ps).ok_or("blok setting terpotong")?);
        }
        out.truncate(BLOCK);
        block_valid(&out).then_some(out).ok_or_else(|| "blok setting tidak dikenal".into())
    }

    fn put_block(&mut self, b: &[u8]) -> Result<(), String> {
        for page in write_pages(self.size, b) {
            self.xfer(&page, 1)?;
        }
        Ok(())
    }

    /// Status, block, debounce and profile, read while one profile stayed active (OpenMouse `readSnapshot`).
    fn snapshot(&mut self) -> Result<(Status, Vec<u8>, u8), String> {
        for _ in 0..3 {
            let st = self.read_status(2)?;
            let block = self.read_block()?;
            let deb = if self.full() { self.read_debounce()? } else { 0 };
            if self.read_profile()? == st.profile {
                self.block = Some(block.clone());
                self.profile = Some(st.profile);
                return Ok((st, block, deb));
            }
        }
        Err("Profil mouse terus berganti saat dibaca.".into())
    }

    /// Writes `want` over `base` and reads it back; a block that does not hold it gets `base` back.
    fn write_block(&mut self, want: &[u8], base: &[u8]) -> Result<(), String> {
        if !block_ok(want, base) {
            return Err("setting ini tidak valid untuk mouse".into());
        }
        self.pending = Some((want.to_vec(), base.to_vec()));
        let sent = self.put_block(want);
        let after = self.read_block();
        if sent.is_ok() && after.as_deref() == Ok(want) {
            self.pending = None;
            self.block = Some(want.to_vec());
            return Ok(());
        }
        self.pending = Some((base.to_vec(), base.to_vec()));
        let _ = self.put_block(base);
        if let Ok(b) = self.read_block() {
            self.block = Some(b);
        }
        self.pending = None;
        Err(match (sent, after) {
            (Err(e), _) => format!("tulis gagal: {e}"),
            (_, Err(e)) => format!("read-back gagal: {e}"),
            _ => "read-back tidak cocok dengan yang ditulis".into(),
        })
    }

    fn write_debounce(&mut self, ms: u8, old: u8) -> Result<(), String> {
        let _ = self.xfer(&req(self.size, DEBOUNCE, SUB_WRITE, &[ms]), 1);
        let after = self.read_debounce();
        if after == Ok(ms) {
            return Ok(());
        }
        if (1..=6).contains(&old) {
            let _ = self.xfer(&req(self.size, DEBOUNCE, SUB_WRITE, &[old]), 1);
            let _ = self.read_debounce();
        }
        Err(match after {
            Ok(_) => "read-back debounce tidak cocok dengan yang ditulis".into(),
            Err(e) => format!("read-back gagal: {e}"),
        })
    }

    /// Selects profile `p` (0-based) and checks the mouse is on it. The mouse loads it as stored.
    fn switch_profile(&mut self, p: u8) -> Result<(), String> {
        let _ = self.xfer(&req(self.size, PROFILE, PROFILE_SET, &[p]), 1);
        match self.read_profile()? {
            now if now == p => Ok(()),
            now => Err(format!("Mouse tetap di profil {}.", now + 1)),
        }
    }

    /// Opens the first FF0A collection that answers the status request (the dongle's twin stays silent).
    fn link(&mut self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        for path in self.paths.clone() {
            let Ok(d) = hid::Device::open(&path) else { continue };
            let size = d.caps.out_len.saturating_sub(1) as usize;
            if page_size(size).is_none() {
                continue;
            }
            self.dev = Some(d);
            self.size = size;
            if self.read_status(1).is_ok() {
                return true;
            }
            self.dev = None;
        }
        false
    }

    fn ensure_link(&mut self) -> Result<(), String> {
        if self.opened() || self.link() {
            Ok(())
        } else {
            Err("Mouse tidak menjawab; gerakkan mouse untuk membangunkannya.".into())
        }
    }

    fn put_state(&self, cx: &Ctx, st: &Status, set: Settings, ev: Event) {
        let profile = (self.full()).then_some(st.profile + 1);
        let bat = Battery { percent: Some(st.battery), charging: st.charging, ..Battery::now() };
        cx.update_event(
            |s| {
                s.settings = Some(set);
                s.profile = profile;
                s.battery = Some(bat);
                s.cable = !st.wireless;
                s.mode = Some(if st.wireless { MODE_DONGLE } else { MODE_CABLE }.into());
                s.responding = true;
                s.error = None;
            },
            ev,
        );
    }

    /// Reads everything again; `button`: the mouse just reported another slot on its own (its DPI button).
    fn reread_as(&mut self, cx: &Ctx, button: bool) -> Option<Settings> {
        if !self.opened() {
            return None;
        }
        self.next_refresh = Some(Instant::now() + REFRESH_EVERY);
        let (st, b, deb) = self.snapshot().ok()?;
        let set = settings_of(&b, deb, self.caps());
        let old = cx.state();
        let profile = self.full().then_some(st.profile + 1);
        if old.settings.as_ref() != Some(&set) || old.profile != profile {
            let ev = match &old.settings {
                Some(o) if button && old.profile == profile && o.active_stage != set.active_stage => Event::DpiButton(set.active_stage),
                _ => Event::Reread,
            };
            self.put_state(cx, &st, set.clone(), ev);
        }
        Some(set)
    }

    /// A copy of what is about to be stored, in `mouse-backup` (as the other drivers keep theirs).
    fn backup(&self, block: &[u8], debounce: u8, profile: u8) -> Result<(), String> {
        let fail = |e: String| format!("gagal menyimpan cadangan isi mouse, tidak ada yang disimpan: {e}");
        let config = CONFIG_DIR.get();
        #[cfg(test)]
        let config = self.sim.as_ref().map(|s| &s.dir).or(config);
        let dir = config.ok_or_else(|| fail("folder config tidak ada".into()))?.join("mouse-backup");
        let hex: String = block.iter().map(|b| format!("{b:02X}")).collect();
        let now = crate::history::now();
        let id = CAPS.id;
        let name = format!("{id}-profil{}-", profile + 1);
        let path = (0..).map(|i| dir.join(format!("{name}{}.json", now + i))).find(|p| !p.exists()).unwrap_or_default();
        let file = serde_json::json!({
            "mouse": id, "profile": profile + 1, "time": now,
            "blocks": { "settings": hex, "debounce": debounce },
        });
        std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
        let tmp = path.with_extension("tmp");
        std::fs::write(&tmp, file.to_string()).and_then(|_| std::fs::rename(&tmp, &path)).map_err(|e| fail(e.to_string()))
    }

    fn open_as(&mut self, cx: &Ctx, pid: u16) {
        self.present = self.scan();
        self.block = None;
        self.profile = None;
        self.pending = None;
        self.next_refresh = Some(Instant::now() + REFRESH_EVERY);
        let name = IDS.iter().find(|i| i.0 == pid).map_or_else(|| format!("{VID:04X}:{pid:04X}"), |i| i.2.to_string());
        let (dongle, max_dpi) = (self.dongle, self.caps().dpi_max);
        cx.update(|s| {
            s.battery_none = false;
            s.connected = true;
            s.responding = false;
            s.cable = !dongle;
            s.mode = Some(if dongle { MODE_DONGLE } else { MODE_CABLE }.into());
            s.error = None;
            s.firmware = Some(Firmware {
                name: format!("Cooler Master {name}"),
                receiver: String::new(),
                mouse: format!("{pid:04X}"),
                model: format!("Cooler Master {name}"),
                max_dpi,
            });
        });
    }
}

impl Driver for Mm712 {
    fn caps(&self) -> &'static Caps {
        if self.full() {
            &CAPS
        } else {
            &CAPS_BASIC
        }
    }

    fn family(&self) -> &'static [(u16, u16)] {
        &[(VID, PAGE)]
    }

    fn model_known(&self) -> bool {
        self.full()
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let plugged = hid::pids_of(VID);
        for &(pid, dongle, _) in IDS.iter().filter(|i| plugged.contains(&i.0)) {
            let paths = candidates(pid);
            if paths.is_empty() {
                continue;
            }
            (self.paths, self.pid, self.known, self.dongle) = (paths, Some(pid), true, dongle);
            // a sleeping mouse behind the dongle answers later: read_all links it then
            self.link();
            self.open_as(cx, pid);
            return Connect::Ok;
        }
        // a new model of the family: only the read-only status request goes to it, kept only when the reply fits
        for pid in super::unlisted(VID, PAGE) {
            let paths = candidates(pid);
            if paths.is_empty() || !has_mouse_collection(pid) {
                continue;
            }
            (self.paths, self.pid, self.known, self.dongle) = (paths, Some(pid), false, false);
            if self.link() {
                self.open_as(cx, pid);
                return Connect::Ok;
            }
            self.release();
        }
        Connect::Absent
    }

    fn is_open(&self) -> bool {
        self.pid.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.pid = None;
        self.known = false;
        self.paths.clear();
        self.pending = None;
        self.block = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if let Err(e) = self.ensure_link() {
            cx.update(|s| {
                s.responding = false;
                s.error = Some(e);
            });
            return;
        }
        self.next_refresh = Some(Instant::now() + REFRESH_EVERY);
        match self.snapshot() {
            Ok((st, b, deb)) => {
                let set = settings_of(&b, deb, self.caps());
                self.put_state(cx, &st, set, Event::Changed);
            }
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if !self.opened() && !self.link() {
            return None;
        }
        let st = self.read_status(1).ok()?;
        if cx.state().cable == st.wireless {
            cx.update(|s| {
                s.cable = !st.wireless;
                s.mode = Some(if st.wireless { MODE_DONGLE } else { MODE_CABLE }.into());
            });
        }
        Some(Battery { percent: Some(st.battery), charging: st.charging, ..Battery::now() })
    }

    fn refresh_model(&mut self, cx: &Ctx) {
        if self.next_refresh.is_some_and(|t| Instant::now() >= t) {
            self.reread_as(cx, false);
        }
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if !self.opened() {
            return Ok(None);
        }
        self.reread_as(cx, false).map(Some).ok_or_else(|| "Mouse tidak menjawab; tidak ada yang ditulis".into())
    }

    /// The mouse sends status reports on its own: another active slot (DPI button) or profile is read at once.
    fn pump(&mut self, cx: &Ctx) {
        let size = self.size;
        let mut moved = false;
        let mut buf = vec![0u8; size + 1];
        for _ in 0..64 {
            #[cfg(test)]
            let n = match self.sim.as_mut().and_then(|s| s.inbox.pop_front()) {
                Some(r) => {
                    buf[..r.len()].copy_from_slice(&r);
                    r.len()
                }
                None => 0,
            };
            #[cfg(not(test))]
            let n = {
                let Some(dev) = self.dev.as_mut() else { return };
                match dev.read_timeout(&mut buf, 0) {
                    Ok(n) => n,
                    Err(e) => {
                        self.dev = None;
                        cx.update(|s| {
                            s.responding = false;
                            s.error = Some(format!("koneksi terputus: {e}"));
                        });
                        return;
                    }
                }
            };
            if n == 0 {
                break;
            }
            if let Some(st) = payload(&buf[..n], size).and_then(parse_status) {
                let slot = self.block.as_ref().map(|b| b[P_ACTIVE]);
                moved |= slot.is_some_and(|a| a != st.active) || self.profile.is_some_and(|p| p != st.profile);
            }
        }
        if moved {
            self.reread_as(cx, true);
        }
    }

    /// Reads the mouse, writes only what differs from that read (block, then debounce), reads every write back. Nothing
    /// is committed: the change is live until power off or a profile switch ("Simpan permanen" stores it).
    fn apply_settings(&mut self, cx: &Ctx, mut new: Settings) -> Result<(), String> {
        self.ensure_link()?;
        let (st, b, deb) = self.snapshot().map_err(|e| format!("baca setting gagal: {e}"))?;
        let caps = self.caps();
        let cur = settings_of(&b, deb, caps);
        // the window saw another profile: nothing is written, State shows the mouse
        if self.full() && cx.state().profile.is_some_and(|p| p != st.profile + 1) {
            self.put_state(cx, &st, cur, Event::Reread);
            return Err(OTHER_PROFILE.into());
        }
        fill_stages(&b, &cur, &mut new);
        check_settings(caps, caps.dpi_max, &new, &cur)?;
        let want = plan_block(&b, &cur, &new);
        let mut r = Ok(());
        if want != b {
            r = self.write_block(&want, &b);
        }
        if r.is_ok() && caps.debounce_max > 0 && new.debounce_ms != cur.debounce_ms {
            r = self.write_debounce(new.debounce_ms, deb);
        }
        // the profile button during the change: select the old profile and the new one again, which loads it as
        // stored (a write that landed there is dropped); the user's choice stays
        if let Ok(p) = self.read_profile() {
            if p != st.profile {
                if self.full() {
                    let _ = self.switch_profile(st.profile).and_then(|_| self.switch_profile(p));
                }
                r = Err(OTHER_PROFILE.into());
            }
        }
        if let Ok((st, b, deb)) = self.snapshot() {
            let set = settings_of(&b, deb, self.caps());
            self.put_state(cx, &st, set, Event::Changed);
        }
        r.map_err(|e| if e == OTHER_PROFILE { e } else { format!("tulis setting gagal: {e}") })
    }

    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        if !self.full() || !(1..=PROFILES).contains(&n) {
            return Err("Mouse ini tidak punya profil onboard.".into());
        }
        self.ensure_link()?;
        let r = self.switch_profile(n - 1);
        self.read_all(cx);
        r
    }

    /// "Simpan permanen di mouse": the mouse is read again; when it holds what the window shows, a backup is written
    /// and the one commit frame stores the active profile.
    fn save_to_mouse(&mut self, cx: &Ctx) -> Result<(), String> {
        if !self.full() {
            return Err("Mouse ini tidak punya simpan permanen.".into());
        }
        self.ensure_link()?;
        let (st, b, deb) = self.snapshot().map_err(|e| format!("baca mouse gagal, tidak ada yang disimpan: {e}"))?;
        let set = settings_of(&b, deb, self.caps());
        let shown = cx.state();
        if shown.settings.as_ref() != Some(&set) || shown.profile != Some(st.profile + 1) {
            self.put_state(cx, &st, set, Event::Reread);
            return Err("Isi mouse beda dengan yang tampil, jadi belum disimpan. Cek lagi lalu simpan.".into());
        }
        self.backup(&b, deb, st.profile)?;
        self.saving = true;
        let r = self.xfer(&req(self.size, COMMIT, 0x01, &[]), 1);
        self.saving = false;
        r.map_err(|e| format!("simpan permanen gagal: {e}"))?;
        if self.read_profile()? != st.profile {
            return Err("Profil mouse berganti saat menyimpan; cek lagi lalu simpan.".into());
        }
        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::protocol::stages;

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02x}")).collect()
    }

    fn bytes(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    /// OpenMouse's default block (mm712-hid.test.ts): slots 2 and 4 of 7 enabled, slot 4 active, 1000 Hz, sleep 300 s.
    fn factory() -> Vec<u8> {
        let mut b = bytes(concat!(
            "0403ff01000001040006070f2c01000a90019001",
            "20032003b004b00440064006800c800c401f401f384a384a",
            "ffff000000ffff00ff00ff0000ffffff8000ff"
        ));
        b.resize(BLOCK, 0);
        b
    }

    #[test]
    fn frames_match_openmouse() {
        let mut b = factory();
        b[P_RATE] = 3; // 500 Hz, as the vendor software writes it
        let pages64: Vec<String> = write_pages(64, &b).iter().map(|p| hex(p)).collect();
        let second = format!("4a010200ff{}", "00".repeat(59));
        assert_eq!(
            pages64,
            [
                "4a82020403ff01000001030006070f2c01000a9001900120032003b004b00440064006800c800c401f401f384a384affff000000ffff00ff00ff0000ffffff80",
                second.as_str(),
            ]
        );
        let pages32 = write_pages(32, &b);
        assert_eq!(pages32.len(), 4);
        assert_eq!(hex(&pages32[0][..3]), "4a8402");
        assert_eq!((pages32[1][1], pages32[3][1]), (1, 3));
        assert_eq!((pages(32), pages(64)), (4, 2));
        let trim = |f: Vec<u8>| hex(&f).trim_end_matches('0').to_string();
        assert_eq!(trim(status_req(32)), "4681");
        assert_eq!(trim(req(64, PROFILE, PROFILE_READ, &[])), "448102");
        assert_eq!(trim(req(64, DEBOUNCE, SUB_READ, &[])), "5c8101");
        assert_eq!(trim(req(64, COMMIT, 0x01, &[])), "548101");
        assert_eq!(trim(read_page(32, 1)), "4a810101");
    }

    /// Status reports captured from a real MM712 (OpenMouse's test).
    #[test]
    fn captured_status() {
        let dongle = parse_status(&bytes("478150030000f29b1e001900010003ff01070000000000000000000000000000")).unwrap();
        assert_eq!(dongle, Status { battery: 25, charging: false, wireless: true, profile: 0, active: 3 });
        let mut cable = bytes("478150030000f29b1e002a01000003ff0107");
        cable.resize(64, 0);
        let cable = parse_status(&cable).unwrap();
        assert_eq!((cable.battery, cable.charging, cable.wireless), (42, true, false));
        // not a status: another reply, a battery over 100, profile 6
        assert!(parse_status(&bytes("4b8101000000000000000000000000000000")).is_none());
        let mut bad = bytes("478150030000f29b1e00c800010003ff0107");
        assert!(parse_status(&bad).is_none());
        bad[10] = 50;
        bad[13] = 5;
        assert!(parse_status(&bad).is_none());
    }

    #[test]
    fn block_to_settings() {
        let b = factory();
        assert_eq!((0..7).map(|s| xy(&b, s).0).collect::<Vec<_>>(), [400, 800, 1200, 1600, 3200, 8000, 19000]);
        assert_eq!(enabled(&b), [1, 3]);
        let s = settings_of(&b, 3, &CAPS);
        assert_eq!((s.dpi_count, s.active_stage, s.dpi, s.rate_idx, s.debounce_ms), (2, 2, stages([800, 1600]), 4, 3));
        assert_eq!((s.extras["lod"], s.extras["angle_snap"], s.extras["sleep"]), (0, 0, 300));
        assert_eq!(settings_of(&b, 3, &CAPS_BASIC).extras.keys().collect::<Vec<_>>(), ["lod"]);
        assert_eq!(settings_of(&b, 3, &CAPS_BASIC).debounce_ms, 0);
        let mut odd = b.clone();
        odd[P_RATE] = 9;
        assert!(!block_valid(&odd));
    }

    /// An MM712 in memory with the live / stored split of OpenMouse's fake: only a commit survives a profile switch.
    pub struct Sim {
        pub dir: std::path::PathBuf,
        size: usize,
        pub active: u8,
        pub stored: Vec<Vec<u8>>,
        pub live: Vec<u8>,
        pub debounce: u8,
        /// Debounce writes are answered but change nothing.
        pub deaf_debounce: bool,
        pub sent: Vec<Vec<u8>>,
        /// The write of this page is lost.
        pub drop_page: Option<usize>,
        /// Press the profile button (to this profile) right before the first request starting with these bytes.
        pub press: Option<(Vec<u8>, u8)>,
        /// Reports the mouse sends on its own.
        pub inbox: std::collections::VecDeque<Vec<u8>>,
    }

    impl Drop for Sim {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    impl Sim {
        fn new(size: usize) -> Sim {
            use std::sync::atomic::{AtomicU32, Ordering};
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!("wisp-cm712-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            Sim {
                dir,
                size,
                active: 0,
                stored: vec![factory(); 5],
                live: factory(),
                debounce: 3,
                deaf_debounce: false,
                sent: Vec::new(),
                drop_page: None,
                press: None,
                inbox: Default::default(),
            }
        }

        pub fn press_profile(&mut self, p: u8) {
            self.active = p;
            self.live = self.stored[p as usize].clone();
        }

        pub fn status(&self) -> Vec<u8> {
            let wireless = self.size == 32;
            let mut s = vec![0u8; self.size + 1];
            s[1..19].copy_from_slice(&[
                0x47, 0x81, 0x50, 0x03, 0, 0, 0xF2, 0x9B, 0x1E, 0, 42, !wireless as u8, wireless as u8, self.active,
                self.live[P_ACTIVE], 0xFF, 1, 7,
            ]);
            s
        }

        pub fn xfer(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
            assert_eq!(f.len(), self.size);
            self.sent.push(f.to_vec());
            if let Some((head, p)) = self.press.clone() {
                if f.starts_with(&head) {
                    self.press = None;
                    self.press_profile(p);
                }
            }
            let ps = page_size(self.size).unwrap();
            let mut r = vec![0u8; self.size + 1];
            r[1..].copy_from_slice(f);
            r[1] = f[0] + 1;
            let (cmd, hdr, sub, a) = (f[0], f[1], f[2], f[3] as usize);
            match (cmd, sub) {
                (STATUS, _) => return Ok(self.status()),
                (PERF, SUB_READ) => {
                    r[2..].fill(0);
                    r[1..4].copy_from_slice(&[PERF + 1, if a == 0 { 0x80 | pages(self.size) as u8 } else { a as u8 }, 1]);
                    let d = &self.live[(a * ps).min(BLOCK)..((a + 1) * ps).min(BLOCK)];
                    r[4..4 + d.len()].copy_from_slice(d);
                }
                (PERF, SUB_WRITE) => {
                    let page = if hdr & 0x80 != 0 { 0 } else { hdr as usize };
                    if self.drop_page != Some(page) {
                        let n = ps.min(BLOCK - page * ps);
                        self.live[page * ps..page * ps + n].copy_from_slice(&f[3..3 + n]);
                    }
                }
                (PROFILE, _) => {
                    if sub == PROFILE_SET {
                        self.press_profile(f[3]);
                    }
                    r[4] = self.active;
                }
                (DEBOUNCE, _) => {
                    if sub == SUB_WRITE && !self.deaf_debounce {
                        self.debounce = f[3];
                    }
                    r[4] = self.debounce;
                }
                (COMMIT, _) => self.stored[self.active as usize] = self.live.clone(),
                _ => return Err("mouse tidak menjawab".into()),
            }
            Ok(r)
        }
    }

    fn sim_mouse(size: usize, known: bool) -> (Mm712, Ctx) {
        use std::sync::{Arc, Mutex};
        let mut d = Mm712 { sim: Some(Sim::new(size)), size, pid: Some(if known { 0x01B7 } else { 0x01FF }), known, ..Default::default() };
        let cx = Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_, _| {}) };
        d.read_all(&cx);
        (d, cx)
    }

    fn sim(d: &mut Mm712) -> &mut Sim {
        d.sim.as_mut().unwrap()
    }

    /// Writes sent (reads left out), as hex without the zero padding.
    fn writes(d: &mut Mm712) -> Vec<String> {
        let s = sim(d);
        std::mem::take(&mut s.sent)
            .iter()
            .filter(|f| f[0] != STATUS && !matches!(f[..3], [PERF | DEBOUNCE, SINGLE, SUB_READ] | [PROFILE, SINGLE, PROFILE_READ]))
            .map(|f| hex(f).trim_end_matches('0').to_string())
            .collect()
    }

    #[test]
    fn reads_status_and_settings() {
        for size in [32, 64] {
            let (_, cx) = sim_mouse(size, true);
            let st = cx.state();
            let s = st.settings.unwrap();
            assert_eq!((s.dpi, s.active_stage, s.debounce_ms), (stages([800, 1600]), 2, 3));
            assert_eq!(st.battery, Some(Battery { percent: Some(42), charging: size == 64, ..Battery::now() }));
            assert_eq!((st.profile, st.cable, st.responding), (Some(1), size == 64, true));
            assert_eq!(st.mode.as_deref(), Some(if size == 32 { MODE_DONGLE } else { MODE_CABLE }));
        }
    }

    /// OpenMouse's "settings written survive a reload", without the commit: polling, lift-off, snapping, sleep,
    /// debounce, one DPI; every other byte stays as read; then save stores it.
    #[test]
    fn settings_are_written_and_read_back() {
        for size in [32, 64] {
            let (mut d, cx) = sim_mouse(size, true);
            writes(&mut d);
            let mut n = cx.state().settings.unwrap();
            n.rate_idx = 2;
            n.debounce_ms = 5;
            n.dpi[0] = 900;
            for (k, v) in [("lod", 1), ("angle_snap", 1), ("sleep", 600)] {
                n.extras.insert(k.into(), v);
            }
            assert_eq!(d.apply_settings(&cx, n.clone()), Ok(()));
            assert_eq!(cx.state().settings.unwrap(), n);
            let w = writes(&mut d);
            assert_eq!(w.len(), pages(size) + 1, "{w:?}");
            assert_eq!(w.last().unwrap(), "5c810205");
            assert!(!w.iter().any(|f| f.starts_with("54")), "no commit");
            let live = sim(&mut d).live.clone();
            let base = factory();
            for i in 0..BLOCK {
                if !matches!(i, 0 | 7 | 12 | 13 | 20..=23) {
                    assert_eq!(live[i], base[i], "byte {i}");
                }
            }
            assert_eq!((live[0], live[7], sleep_of(&live), xy(&live, 1)), (0x07, 2, 600, (900, 900)));
            assert_eq!(sim(&mut d).stored[0], base, "live only");
            assert_eq!(d.save_to_mouse(&cx), Ok(()));
            assert_eq!(writes(&mut d), ["548101"]);
            assert_eq!(sim(&mut d).stored[0], live);
            assert_eq!(std::fs::read_dir(sim(&mut d).dir.join("mouse-backup")).unwrap().count(), 1, "a backup first");
        }
    }

    #[test]
    fn stage_count_grows_at_the_end() {
        let (mut d, cx) = sim_mouse(32, true);
        let mut n = cx.state().settings.unwrap();
        n.dpi_count = 3; // DPI 0: the slot's own value
        assert_eq!(d.apply_settings(&cx, n), Ok(()));
        let s = cx.state().settings.unwrap();
        assert_eq!((s.dpi, s.active_stage), (stages([800, 1600, 400]), 2), "the active DPI does not change");
        let mut n = s.clone();
        n.dpi[2] = 3000;
        assert_eq!(d.apply_settings(&cx, n), Ok(()));
        assert_eq!(cx.state().settings.unwrap().dpi, stages([800, 1600, 3000]));
        let mut n = cx.state().settings.unwrap();
        (n.dpi_count, n.active_stage) = (1, 1);
        assert_eq!(d.apply_settings(&cx, n), Ok(()));
        let s = cx.state().settings.unwrap();
        assert_eq!((s.dpi_count, s.dpi[0], s.active_stage), (1, 800, 1));
        // a stored value the window would not offer (Y 0) moves as it is
        let (mut d, cx) = sim_mouse(64, true);
        sim(&mut d).live[22..24].copy_from_slice(&[0, 0]);
        d.read_all(&cx);
        let mut n = cx.state().settings.unwrap();
        n.dpi_count = 3;
        assert_eq!(d.apply_settings(&cx, n), Ok(()));
        let live = sim(&mut d).live.clone();
        assert_eq!((xy(&live, 0), xy(&live, 1), xy(&live, 2)), ((800, 0), (1600, 1600), (400, 400)));
    }

    #[test]
    fn failed_write_is_put_back() {
        let (mut d, cx) = sim_mouse(32, true);
        let s = cx.state().settings.unwrap();
        writes(&mut d);
        sim(&mut d).drop_page = Some(1); // stage 2 sits on page 1, which the radio loses
        let mut n = s.clone();
        n.dpi[0] = 1000;
        assert!(d.apply_settings(&cx, n).unwrap_err().contains("read-back"));
        assert_eq!(sim(&mut d).live, factory());
        assert_eq!(writes(&mut d).len(), 8, "4 pages, then the old 4");
        assert_eq!(cx.state().settings.unwrap(), s);
        sim(&mut d).drop_page = None;
        // a debounce that does not stay: the old one goes back
        let mut n = s;
        n.debounce_ms = 6;
        sim(&mut d).deaf_debounce = true;
        assert!(d.apply_settings(&cx, n.clone()).is_err());
        assert_eq!(writes(&mut d), ["5c810206", "5c810203"]);
        sim(&mut d).deaf_debounce = false;
        assert_eq!(d.apply_settings(&cx, n), Ok(()));
        assert_eq!((sim(&mut d).debounce, cx.state().settings.unwrap().debounce_ms), (6, 6));
    }

    /// OpenMouse: "saves nothing when the profile button is pressed" before a page / the read-back.
    #[test]
    fn profile_button_during_a_change() {
        for head in [vec![PERF, 0x82, SUB_WRITE], vec![PERF, 0x01, SUB_WRITE], vec![PERF, SINGLE, SUB_READ]] {
            let (mut d, cx) = sim_mouse(64, true);
            let mut other = factory();
            other[..4].copy_from_slice(&[0x02, 0x01, 0xFF, 0x01]);
            sim(&mut d).stored[1] = other.clone();
            let stored = sim(&mut d).stored.clone();
            let mut n = cx.state().settings.unwrap();
            n.rate_idx = 1;
            sim(&mut d).press = Some((head.clone(), 1));
            assert_eq!(d.apply_settings(&cx, n), Err(OTHER_PROFILE.into()), "{head:02X?}");
            assert_eq!(sim(&mut d).stored, stored, "nothing stored");
            assert_eq!(sim(&mut d).active, 1, "the user's profile choice stays");
            assert_eq!(sim(&mut d).live, other, "and runs as stored");
            assert_eq!(cx.state().profile, Some(2));
        }
    }

    #[test]
    fn save_refuses_what_the_window_does_not_show() {
        let (mut d, cx) = sim_mouse(32, true);
        sim(&mut d).live[P_RATE] = 1; // changed behind the window's back
        assert!(d.save_to_mouse(&cx).unwrap_err().contains("beda"));
        assert!(writes(&mut d).is_empty());
        assert_eq!(cx.state().settings.unwrap().rate_idx, 1);
        assert_eq!(d.save_to_mouse(&cx), Ok(()));
        // a family mouse has no save
        let (mut d, cx) = sim_mouse(32, false);
        assert!(d.save_to_mouse(&cx).is_err() && writes(&mut d).is_empty());
    }

    #[test]
    fn profiles() {
        let (mut d, cx) = sim_mouse(32, true);
        sim(&mut d).stored[2][P_RATE] = 3;
        assert_eq!(d.set_profile(&cx, 3), Ok(()));
        let st = cx.state();
        assert_eq!((st.profile, st.settings.unwrap().rate_idx), (Some(3), 3));
        assert_eq!(writes(&mut d), ["44810102"]);
        assert!(d.set_profile(&cx, 6).is_err() && writes(&mut d).is_empty());
    }

    #[test]
    fn dpi_button_report_pops_up() {
        use std::sync::{Arc, Mutex};
        let (mut d, mut cx) = sim_mouse(32, true);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        cx.on_event = Box::new(move |_, e| log.lock().unwrap().push(if let Event::DpiButton(n) = e { n } else { 0 }));
        let s = sim(&mut d);
        let status = s.status();
        s.inbox.push_back(status.clone()); // nothing new
        d.pump(&cx);
        assert!(seen.lock().unwrap().is_empty());
        sim(&mut d).live[P_ACTIVE] = 1; // the DPI button: slot 2 = stage 1
        let status = sim(&mut d).status();
        sim(&mut d).inbox.push_back(status);
        d.pump(&cx);
        assert_eq!(*seen.lock().unwrap(), [1]);
        assert_eq!(cx.state().settings.unwrap().active_stage, 1);
    }

    #[test]
    fn whitelist() {
        for size in [32, 64] {
            let mut d = Mm712 { size, pid: Some(0x01B7), known: true, ..Default::default() };
            let r = |cmd, sub, args: &[u8]| req(size, cmd, sub, args);
            assert!(d.allowed(&status_req(size)) && d.allowed(&r(PROFILE, PROFILE_READ, &[])) && d.allowed(&r(DEBOUNCE, SUB_READ, &[])));
            assert!(d.allowed(&read_page(size, pages(size) as u8 - 1)) && !d.allowed(&read_page(size, pages(size) as u8)));
            assert!(d.allowed(&r(PROFILE, PROFILE_SET, &[4])) && !d.allowed(&r(PROFILE, PROFILE_SET, &[5])));
            assert!(d.allowed(&r(DEBOUNCE, SUB_WRITE, &[6])) && !d.allowed(&r(DEBOUNCE, SUB_WRITE, &[0])) && !d.allowed(&r(DEBOUNCE, SUB_WRITE, &[7])));
            // commit only while saving; buttons, lighting, anything else never
            assert!(!d.allowed(&r(COMMIT, 0x01, &[])));
            d.saving = true;
            assert!(d.allowed(&r(COMMIT, 0x01, &[])));
            for f in [r(0x48, 0x04, &[3, 0xE8, 0]), r(0x48, SUB_READ, &[0]), r(0x4C, 0x04, &[0]), r(0x4C, 0x08, &[3]), r(0x40, 0, &[]), vec![0; size]] {
                assert!(!d.allowed(&f), "{f:02X?}");
            }
            assert!(!d.allowed(&status_req(if size == 32 { 64 } else { 32 })), "the other link's size");
            // block pages: only those of the pending block, and only when it changes known fields within range
            let base = factory();
            let mut want = base.clone();
            want[P_RATE] = 2;
            assert!(!d.allowed(&write_pages(size, &want)[0]), "nothing pending");
            d.pending = Some((want.clone(), base.clone()));
            assert!(write_pages(size, &want).iter().all(|p| d.allowed(p)));
            assert!(!d.allowed(&write_pages(size, &base)[0]), "not the pending block");
            for (i, v) in [(2usize, 0u8), (P_FLAGS, 0x0C), (P_RATE, 5), (P_ACTIVE, 7), (P_MASK, 0), (P_MASK, 0x8A), (40, 0x01), (60, 1)] {
                let mut bad = want.clone();
                bad[i] = v;
                assert!(!block_ok(&bad, &base), "byte {i} = {v:02X}");
            }
            let mut moved = base.clone();
            set_xy(&mut moved, 0, xy(&base, 6)); // a stored value moved
            set_xy(&mut moved, 1, (38000, 50 * 3));
            assert!(block_ok(&moved, &base));
            set_xy(&mut moved, 2, (38050, 400));
            assert!(!block_ok(&moved, &base), "over 38000");
            // a family mouse: reads only
            let f = Mm712 { size, pid: Some(0x01FF), known: false, saving: true, ..Default::default() };
            assert!(f.allowed(&status_req(size)) && f.allowed(&read_page(size, 0)));
            assert!(!f.allowed(&r(PROFILE, PROFILE_SET, &[0])) && !f.allowed(&r(DEBOUNCE, SUB_WRITE, &[3])) && !f.allowed(&r(COMMIT, 1, &[])));
        }
    }

    /// The family identify: one read-only status; a reply that is no MM712 status keeps the device closed.
    #[test]
    fn family_identify() {
        let (mut d, cx) = sim_mouse(32, false);
        assert!(!d.model_known() && std::ptr::eq(d.caps(), &CAPS_BASIC));
        let st = cx.state();
        assert_eq!((st.profile, st.settings.as_ref().unwrap().extras.len()), (None, 1));
        let first = sim(&mut d).sent[0].clone();
        assert_eq!(first, status_req(32), "the status request first");
        // basic: DPI / polling / lift-off only, no stage count, debounce or sleep
        let s = st.settings.unwrap();
        let mut n = s.clone();
        n.dpi_count = 3;
        assert!(d.apply_settings(&cx, n).is_err());
        let mut n = s.clone();
        n.dpi[0] = 16050;
        assert!(d.apply_settings(&cx, n).is_err());
        let mut n = s.clone();
        n.extras.insert("sleep".into(), 600);
        assert!(d.apply_settings(&cx, n).is_err());
        writes(&mut d);
        let mut n = s;
        (n.dpi[0], n.rate_idx) = (16000, 3);
        n.extras.insert("lod".into(), 1);
        assert_eq!(d.apply_settings(&cx, n), Ok(()));
        assert!(writes(&mut d).iter().all(|f| f.starts_with("4a")));
        assert_eq!(d.family(), [(0x2516, 0xFF0A)]);
        // a reply that is not a status
        for bad in ["4681", "4701", "47815003000000000000c8", "4881500300000000000019"] {
            let mut r = bytes(bad);
            r.resize(32, 0);
            assert!(parse_status(&r).is_none(), "{bad}");
        }
    }

    #[test]
    fn caps_match_whitelist() {
        for caps in [&CAPS, &CAPS_BASIC] {
            let b = factory();
            let cur = settings_of(&b, 3, caps);
            for v in (0..=DPI_MAX + 100).step_by(50) {
                let mut n = cur.clone();
                n.dpi[1] = v;
                let caps_ok = check_settings(caps, caps.dpi_max, &n, &cur).is_ok();
                let want = plan_block(&b, &cur, &n);
                let wire_ok = caps_ok && block_ok(&want, &b);
                let step = caps.dpi_step;
                assert_eq!(caps_ok, v >= 100 && v % step == 0 && v <= caps.dpi_max, "{} {v}", caps.id);
                assert_eq!(caps_ok, wire_ok, "{} {v}", caps.id);
            }
            assert!(caps.rates_hz.iter().all(|&r| r < 8000));
            assert!(!caps.buttons && !caps.macros && caps.onboard.lighting.is_none() && !caps.verified);
        }
        assert!(CAPS.onboard.save_permanent && !CAPS_BASIC.onboard.save_permanent && CAPS_BASIC.onboard.profiles == 0);
    }
}
