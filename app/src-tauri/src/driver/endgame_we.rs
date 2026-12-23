// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/endgame-gear/wireless.ts, src/drivers/endgame/egg-we-hid.ts, src/drivers/endgame/egg-we-control.ts
//! Endgame Gear WE series (OP1we, XM2we), VID 0x3367: the OEM "OemDrv" protocol family (the same frames as
//! `compx_brands` / `rexus`). Built from OpenMouse's codec and driver only; no WE mouse was tested here, so
//! `verified: false`. Evidence and left-out list: docs/endgame-protocol.md.
//!
//! - transport: FEATURE report 8 (17 bytes) on usage page 0xFF02, answers as INPUT report 9 (17 bytes) on 0xFF01;
//!   frame `08 cmd 00 addrHi addrLo len data ck`, ck = 0x55 - sum (byte for byte `compx_brands::req_read/req_write`).
//! - profile EEPROM 0x00..0xB5 read in 8-byte pieces (OpenMouse `WE_MAX_EEPROM_CHUNK`): report-rate divider pair
//!   at 0x00, stage count 0x02, active stage 0x04 (read only), LOD 0x0A (1 = 1 mm, 2 = 2 mm), eight DPI records
//!   `[x, y, flags, ck]` at 0x0C (cpi = (b + 1) * 50, 50..12800). Every value is a pair `[v, 0x55 - v]`.
//! - battery: GetPower (04), percent at payload 5, charging at 6.
//! - telling it apart: PIDs 0x1970 / 0x1972 / 0x1968 / 0x1982 are also used by the OP1w / XM2w 4K, which speak the
//!   OP1-8K protocol (`endgame_op1`). A device with any collection whose feature report is 64 bytes or more (the
//!   OP1 0xA0/0xA1 reports) is never opened here, as OpenMouse's `hasOp1EightKCommandReport` does. A WE device must
//!   have the 17-byte FF02 / FF01 pair and answer the read of its profile header with valid pairs.
//!
//! Sent: ReadEEPROM (08) inside the profile, WriteEEPROM (07) of the rate pair, the LOD pair and DPI records with
//! values the official app offers, GetPower (04). Never: pairing, firmware, reset, profile switch, debounce / sleep
//! (OpenMouse leaves them vendor-only), the stage count or the active stage.

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::compx_brands::{req_battery, req_read, req_write, LEN, RID};
use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, Onboard};
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, DEFAULT_SETTINGS};

pub const VID: u16 = 0x3367;
const CMD_PAGE: u16 = 0xFF02;
const NOTE_PAGE: u16 = 0xFF01;
const REPLY_ID: u8 = 9;
const POWER: u8 = 0x04;
const WRITE: u8 = 0x07;
const READ: u8 = 0x08;
const CHUNK: usize = 8;
const PROFILE_END: usize = 0xB5;
const A_RATE: usize = 0x00;
const A_COUNT: usize = 0x02;
const A_STAGE: usize = 0x04;
const A_LOD: usize = 0x0A;
const A_DPI: usize = 0x0C;
const STAGES: usize = 8;
const KEEP: u8 = 0;
const DPI_MIN: u16 = 50;
const DPI_MAX: u16 = 12800;
const GAP: Duration = Duration::from_millis(35);
const RATES: [u16; 4] = [125, 250, 500, 1000];
/// Report-rate divider per entry of `RATES` (`weEncodeReportRate`).
const DIVIDERS: [u8; 4] = [8, 4, 2, 1];

const CABLES: [u16; 2] = [0x1962, 0x1972];
const RECEIVERS: [u16; 5] = [0x1961, 0x1970, 0x1960, 0x1968, 0x1982];
const XM2: [u16; 3] = [0x1960, 0x1968, 0x1982];
const USB_IDS: [(u16, u16); 7] =
    [(VID, 0x1962), (VID, 0x1972), (VID, 0x1961), (VID, 0x1970), (VID, 0x1960), (VID, 0x1968), (VID, 0x1982)];

/// Protocol family: an unlisted 0x3367 id with an FF02 collection is tried with the read of its profile header.
const FAMILY: [(u16, u16); 1] = [(VID, CMD_PAGE)];

const LOD: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
static EXTRAS: [Extra; 1] = [Extra { key: "lod", label: "Lift-off distance", options: LOD }];

const fn caps(name: &'static str, models: &'static [&'static str]) -> Caps {
    Caps {
        id: "egg-we",
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: DPI_MIN,
        dpi_max: DPI_MAX,
        dpi_step: 50,
        rates_hz: &RATES,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: STAGES as u8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras: &EXTRAS,
        reset: false,
        // a model that is in no list has an unknown sensor: its DPI is shown, never written
        onboard: Onboard { dpi_readonly: models.is_empty(), ..super::NO_ONBOARD },
        official_app: Some("Endgame Gear"),
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &USB_IDS,
    }
}

pub static CAPS: Caps = caps("Endgame Gear OP1we / XM2we", &["Endgame Gear OP1we", "Endgame Gear XM2we"]);
/// A mouse of this family whose USB id is in no list: the same basic settings, model unknown.
pub static CAPS_BASIC: Caps = caps("Endgame Gear (model belum dikenal)", &[]);

fn model_name(pid: u16) -> &'static str {
    if XM2.contains(&pid) {
        "Endgame Gear XM2we"
    } else {
        "Endgame Gear OP1we"
    }
}

fn check(b: &[u8]) -> u8 {
    0x55u8.wrapping_sub(b.iter().fold(0u8, |a, x| a.wrapping_add(*x)))
}

fn pair(img: &[u8], a: usize) -> Option<u8> {
    (img.len() > a + 1 && img[a + 1] == check(&img[a..a + 1])).then_some(img[a])
}

fn stage_record(dpi: u16, flags: u8) -> Option<[u8; 4]> {
    if !(DPI_MIN..=DPI_MAX).contains(&dpi) || dpi % 50 != 0 {
        return None;
    }
    let b = (dpi / 50 - 1) as u8;
    Some([b, b, flags, check(&[b, b, flags])])
}

fn stage_dpi(r: &[u8]) -> Option<u16> {
    (r.len() >= 4 && r[3] == check(&r[..3])).then(|| (r[0] as u16 + 1) * 50)
}

/// The profile header (rate, stage count, active stage) is a WE profile: what the identify read checks.
fn header_ok(img: &[u8]) -> bool {
    pair(img, A_RATE).is_some_and(|d| DIVIDERS.contains(&d))
        && pair(img, A_COUNT).is_some_and(|n| (1..=STAGES as u8).contains(&n))
        && pair(img, A_STAGE).is_some_and(|s| (s as usize) < STAGES)
}

/// Settings of a profile image (0x00..0xB5); None when a field it needs does not check.
pub fn parse(img: &[u8]) -> Option<Settings> {
    if !header_ok(img) {
        return None;
    }
    let mut s = DEFAULT_SETTINGS;
    let div = pair(img, A_RATE)?;
    s.rate_idx = DIVIDERS.iter().position(|&d| d == div).map_or(KEEP, |i| i as u8 + 1);
    let count = pair(img, A_COUNT)?;
    s.dpi_count = count;
    s.active_stage = pair(img, A_STAGE)?.min(count - 1) + 1;
    s.dpi = [0; crate::protocol::STAGES];
    for i in 0..count as usize {
        s.dpi[i] = stage_dpi(&img[A_DPI + 4 * i..A_DPI + 4 * i + 4])?;
    }
    s.scroll_reversed = false;
    s.debounce_ms = 0;
    s.extras.clear();
    if let Some(l) = pair(img, A_LOD).filter(|l| LOD.iter().any(|(v, _)| *v == *l as u16)) {
        s.extras.insert("lod".into(), l as u16);
    }
    Some(s)
}

/// The writes (address, bytes) that turn `cur` (read from `img`) into `new`.
fn plan(img: &[u8], cur: &Settings, new: &Settings, dpi_ok: bool) -> Result<Vec<(usize, Vec<u8>)>, String> {
    if new.active_stage != cur.active_stage {
        return Err("stage aktif hanya bisa diganti dengan tombol DPI di mouse".into());
    }
    let mut out = Vec::new();
    if new.rate_idx != KEEP && new.rate_idx != cur.rate_idx {
        let d = DIVIDERS[new.rate_idx as usize - 1];
        out.push((A_RATE, vec![d, check(&[d])]));
    }
    for i in 0..cur.dpi_count as usize {
        if dpi_ok && new.dpi[i] != cur.dpi[i] {
            let a = A_DPI + 4 * i;
            let rec = stage_record(new.dpi[i], img[a + 2]).ok_or_else(|| format!("DPI {} tidak didukung", new.dpi[i]))?;
            out.push((a, rec.to_vec()));
        }
    }
    if let Some(&l) = new.extras.get("lod").filter(|v| cur.extras.get("lod") != Some(v)) {
        let l = l as u8;
        out.push((A_LOD, vec![l, check(&[l])]));
    }
    Ok(out)
}

/// The whitelist: every frame is checked right before it goes out.
pub fn allowed(f: &[u8; LEN]) -> bool {
    if f[0] != RID || f[16] != check(&f[..16]) || f[2] != 0 {
        return false;
    }
    let addr = ((f[3] as usize) << 8) | f[4] as usize;
    let len = f[5] as usize;
    let data = &f[6..6 + len.min(10)];
    let rest_zero = f[6 + len.min(10)..16].iter().all(|&b| b == 0);
    match f[1] {
        POWER => addr == 0 && len == 0 && rest_zero,
        READ => (1..=CHUNK).contains(&len) && addr + len <= PROFILE_END && f[6..16].iter().all(|&b| b == 0),
        WRITE => rest_zero && field_ok(addr, data),
        _ => false,
    }
}

fn field_ok(addr: usize, d: &[u8]) -> bool {
    match (addr, d.len()) {
        (A_RATE, 2) => d[1] == check(&d[..1]) && DIVIDERS.contains(&d[0]),
        (A_LOD, 2) => d[1] == check(&d[..1]) && LOD.iter().any(|(v, _)| *v == d[0] as u16),
        (a, 4) if (A_DPI..A_DPI + 4 * STAGES).contains(&a) && (a - A_DPI) % 4 == 0 => {
            d[0] == d[1] && d[3] == check(&d[..3])
        }
        _ => false,
    }
}

// ---------- driver ----------

pub struct EggWe {
    cmd: Option<hid::Device>,
    note: Option<hid::Device>,
    present: Vec<(u16, u16)>,
    pid: u16,
    known: bool,
    wireless: bool,
    /// A frame outside the whitelist that may go out once: old bytes a failed write replaced, put back as read.
    undo: Option<[u8; LEN]>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for EggWe {
    fn default() -> Self {
        EggWe {
            cmd: None,
            note: None,
            present: Vec::new(),
            pid: 0,
            known: true,
            wireless: false,
            undo: None,
            #[cfg(test)]
            sim: None,
        }
    }
}

/// Any collection of this id with a feature report of 64 bytes or more: an OP1-8K protocol device (4K dongle / mouse).
fn speaks_op1(pid: u16) -> bool {
    hid::collections(VID, pid).iter().any(|(_, c)| c.feature_len >= 64)
}

impl EggWe {
    fn scan(&self) -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        let mut out: Vec<(u16, u16)> = USB_IDS.iter().copied().filter(|id| ids.contains(id)).collect();
        out.extend(super::unlisted(VID, CMD_PAGE).into_iter().map(|p| (VID, p)));
        out
    }

    fn xfer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
        if !allowed(f) && self.undo.as_ref() != Some(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist Endgame Gear WE"));
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.answer(f);
        }
        let (Some(cmd), Some(note)) = (self.cmd.as_mut(), self.note.as_mut()) else { return Err("device belum dibuka".into()) };
        let mut buf = [0u8; 65];
        while note.read_timeout(&mut buf, 0)? > 0 {}
        for attempt in 0..2 {
            if attempt > 0 {
                sleep(Duration::from_millis(100));
            }
            cmd.set_feature(RID, &f[1..])?;
            let end = Instant::now() + Duration::from_millis(900);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let n = note.read_timeout(&mut buf, left.as_millis() as i32)?;
                if n == 0 {
                    break;
                }
                if n >= LEN && buf[0] == REPLY_ID && buf[1] == f[1] {
                    if buf[2] != 0 {
                        return Err(format!("mouse menolak perintah (status {:02X})", buf[2]));
                    }
                    let mut out = [0u8; LEN];
                    out.copy_from_slice(&buf[..LEN]);
                    return Ok(out);
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn read(&mut self, addr: usize, len: usize) -> Result<Vec<u8>, String> {
        let mut out = Vec::with_capacity(len);
        while out.len() < len {
            let a = addr + out.len();
            let n = CHUNK.min(len - out.len());
            let r = self.xfer(&req_read(a, n))?;
            if r[4] != a as u8 || r[5] as usize != n {
                return Err("jawaban baca tidak cocok".into());
            }
            out.extend_from_slice(&r[6..6 + n]);
            if self.wireless && out.len() < len {
                self.pause(GAP);
            }
        }
        Ok(out)
    }

    fn pause(&self, d: Duration) {
        #[cfg(test)]
        if self.sim.is_some() {
            return;
        }
        sleep(d);
    }

    fn read_profile(&mut self) -> Result<(Vec<u8>, Settings), String> {
        let img = self.read(0, PROFILE_END)?;
        let s = parse(&img).ok_or("profil di mouse tidak terbaca")?;
        Ok((img, s))
    }

    fn write(&mut self, writes: &[(usize, Vec<u8>)]) -> Result<(), String> {
        for (a, d) in writes {
            self.xfer(&req_write(*a, d))?;
            if self.wireless {
                self.pause(GAP);
            }
        }
        Ok(())
    }

    /// Puts back the bytes `writes` replaced, as they were read (each frame allowed once).
    fn roll_back(&mut self, img: &[u8], writes: &[(usize, Vec<u8>)]) {
        for (a, d) in writes {
            let f = req_write(*a, &img[*a..*a + d.len()]);
            self.undo = Some(f);
            let _ = self.xfer(&f);
        }
        self.undo = None;
    }

    fn battery(&mut self) -> Option<Battery> {
        let r = self.xfer(&req_battery()).ok()?;
        (r[6] <= 100).then_some(Battery { percent: Some(r[6]), charging: r[7] != 0, ..Battery::now() })
    }

    fn publish(&self, cx: &Ctx, s: Settings) {
        cx.update(|st| {
            st.settings = Some(s);
            st.responding = true;
            st.error = None;
        });
    }

    /// Opens the FF02 / FF01 pair of `pid` and reads the profile header; true when it is a WE profile.
    fn open(&mut self, pid: u16) -> Result<bool, String> {
        if speaks_op1(pid) {
            return Ok(false);
        }
        let cmds = hid::find_named(VID, pid, CMD_PAGE, None);
        let notes = hid::find_named(VID, pid, NOTE_PAGE, None);
        let mut why = None;
        for (cp, _) in &cmds {
            for (np, _) in &notes {
                let (c, n) = match (hid::Device::open(cp), hid::Device::open(np)) {
                    (Ok(c), Ok(n)) => (c, n),
                    (Err(e), _) | (_, Err(e)) => {
                        why = Some(format!("gagal membuka device: {e}"));
                        continue;
                    }
                };
                if c.caps.feature_len as usize != LEN || n.caps.in_len as usize != LEN {
                    continue;
                }
                self.cmd = Some(c);
                self.note = Some(n);
                self.wireless = RECEIVERS.contains(&pid);
                if self.read(0, CHUNK).is_ok_and(|h| header_ok(&h)) {
                    return Ok(true);
                }
                self.cmd = None;
                self.note = None;
            }
        }
        why.map_or(Ok(false), Err)
    }

    fn opened(&mut self, cx: &Ctx, pid: u16, present: Vec<(u16, u16)>) -> Connect {
        self.pid = pid;
        self.known = USB_IDS.contains(&(VID, pid));
        self.present = present;
        let name = if self.known { model_name(pid) } else { "Endgame Gear (model belum dikenal)" };
        let wireless = self.wireless;
        cx.update(|s| {
            s.connected = true;
            s.responding = false;
            s.cable = !wireless;
            s.mode = Some(if wireless { "2.4G" } else { "USB" }.into());
            s.error = None;
            s.battery_none = false;
            s.firmware = Some(Firmware { name: name.into(), receiver: String::new(), mouse: String::new(), model: name.into(), max_dpi: DPI_MAX });
        });
        Connect::Ok
    }
}

impl Driver for EggWe {
    fn caps(&self) -> &'static Caps {
        if self.known {
            &CAPS
        } else {
            &CAPS_BASIC
        }
    }

    fn family(&self) -> &'static [(u16, u16)] {
        &FAMILY
    }

    fn model_known(&self) -> bool {
        self.known
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let mut present = self.scan();
        if present.is_empty() {
            return Connect::Absent;
        }
        // the cable reaches the mouse directly even while a receiver is plugged in
        present.sort_by_key(|id| !CABLES.contains(&id.1));
        let mut last = None;
        for &(_, pid) in &present.clone() {
            match self.open(pid) {
                Ok(true) => return self.opened(cx, pid, present),
                Ok(false) => {}
                Err(e) => last = Some(e),
            }
        }
        match last {
            Some(why) => {
                cx.update(|s| s.error = Some(why));
                Connect::Failed
            }
            None => Connect::Absent,
        }
    }

    fn is_open(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.cmd.is_some() && self.note.is_some()
    }

    fn release(&mut self) {
        self.cmd = None;
        self.note = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.read_profile() {
            Ok((_, s)) => {
                let bat = self.battery();
                cx.update(|st| {
                    if bat.is_some() {
                        st.battery = bat;
                    }
                });
                self.publish(cx, s);
            }
            Err(e) => cx.update(|st| {
                st.responding = false;
                st.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        self.battery()
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let (_, s) = self.read_profile().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, s.clone());
        Ok(Some(s))
    }

    fn pump(&mut self, _cx: &Ctx) {
        // unsolicited input reports are not decoded (OpenMouse does not either): drop them
        if let Some(note) = self.note.as_mut() {
            let mut buf = [0u8; 65];
            while note.read_timeout(&mut buf, 0).is_ok_and(|n| n > 0) {}
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let (img, cur) = self.read_profile().map_err(|e| format!("baca setting gagal: {e}"))?;
        let fix = |s: &Settings| {
            let mut c = s.clone();
            if c.rate_idx == KEEP {
                c.rate_idx = 1;
            }
            c
        };
        check_settings(self.caps(), DPI_MAX, &fix(&new), &fix(&cur))?;
        let writes = plan(&img, &cur, &new, self.known)?;
        if writes.is_empty() {
            return Ok(());
        }
        let sent = self.write(&writes);
        let back = self.read(0, PROFILE_END);
        let ok = sent.is_ok() && back.as_ref().is_ok_and(|b| writes.iter().all(|(a, d)| b[*a..*a + d.len()] == d[..]));
        if !ok {
            self.roll_back(&img, &writes);
        }
        if let Ok((_, s)) = self.read_profile() {
            self.publish(cx, s);
        }
        sent?;
        back.map_err(|e| format!("baca ulang setting gagal: {e}"))?;
        if !ok {
            return Err("mouse tidak menyimpan setting (dibaca ulang berbeda); dikembalikan".into());
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::device::State;
    use std::sync::{Arc, Mutex};

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// A WE mouse: answers reads and writes from its profile image; `keep` = it ignores writes.
    pub struct Sim {
        pub img: Vec<u8>,
        pub keep: bool,
        pub sent: Vec<[u8; LEN]>,
    }

    impl Sim {
        pub fn new() -> Self {
            let mut img = vec![0u8; 0x200];
            let put = |img: &mut Vec<u8>, a: usize, v: u8| {
                img[a] = v;
                img[a + 1] = check(&[v]);
            };
            put(&mut img, A_RATE, 1);
            put(&mut img, A_COUNT, 4);
            put(&mut img, A_STAGE, 1);
            put(&mut img, A_LOD, 1);
            for (i, d) in [400u16, 800, 1600, 3200, 6400, 800, 800, 800].iter().enumerate() {
                img[A_DPI + 4 * i..A_DPI + 4 * i + 4].copy_from_slice(&stage_record(*d, 0).unwrap());
            }
            Sim { img, keep: false, sent: Vec::new() }
        }

        pub fn answer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
            self.sent.push(*f);
            let addr = ((f[3] as usize) << 8) | f[4] as usize;
            let len = f[5] as usize;
            let mut r = [0u8; LEN];
            r[0] = REPLY_ID;
            r[1] = f[1];
            r[3] = f[3];
            r[4] = f[4];
            r[5] = f[5];
            match f[1] {
                READ => r[6..6 + len].copy_from_slice(&self.img[addr..addr + len]),
                WRITE if !self.keep => self.img[addr..addr + len].copy_from_slice(&f[6..6 + len]),
                POWER => {
                    r[6] = 77;
                    r[7] = 1;
                }
                _ => {}
            }
            Ok(r)
        }
    }

    fn ctx() -> (Ctx, Arc<Mutex<State>>) {
        let shared = Arc::new(Mutex::new(State::default()));
        (Ctx { shared: shared.clone(), on_event: Box::new(|_, _| {}) }, shared)
    }

    fn driver() -> EggWe {
        EggWe { sim: Some(Sim::new()), pid: 0x1962, ..Default::default() }
    }

    /// Frames as OpenMouse's `weBuildReadEepromPayload` / `weBuildWriteEepromPayload` / `weBuildCmdPayload` build
    /// them (report id 8 + 16-byte payload, whole report sums to 0x55).
    #[test]
    fn frames_match_openmouse() {
        assert_eq!(hex(&req_read(0, 8)), "08 08 00 00 00 08 00 00 00 00 00 00 00 00 00 00 3D");
        assert_eq!(hex(&req_read(0xB0, 5)), "08 08 00 00 B0 05 00 00 00 00 00 00 00 00 00 00 90");
        assert_eq!(hex(&req_write(A_RATE, &[2, 0x53])), "08 07 00 00 00 02 02 53 00 00 00 00 00 00 00 00 EF");
        assert_eq!(hex(&req_battery()), "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49");
        for f in [req_read(0, 8), req_read(0xB0, 5), req_write(A_RATE, &[2, 0x53]), req_battery()] {
            assert_eq!(f.iter().fold(0u8, |a, b| a.wrapping_add(*b)), 0x55);
        }
        // stage record: 1600 cpi = byte 31, crc 0x55 - (31 + 31 + 0)
        assert_eq!(stage_record(1600, 0).unwrap(), [31, 31, 0, 0x55u8.wrapping_sub(62)]);
        assert_eq!(stage_dpi(&stage_record(12800, 0x11).unwrap()), Some(12800));
    }

    #[test]
    fn whitelist_refuses_other_commands() {
        assert!(allowed(&req_read(0, 8)));
        assert!(!allowed(&req_read(0, 9)), "more than 8 bytes");
        assert!(!allowed(&req_read(0xB4, 2)), "past the profile");
        assert!(allowed(&req_write(A_LOD, &[2, 0x53])));
        assert!(!allowed(&req_write(A_LOD, &[3, 0x52])), "LOD 3 is not offered");
        assert!(!allowed(&req_write(A_STAGE, &[1, 0x54])), "the active stage is never written");
        assert!(!allowed(&req_write(A_COUNT, &[2, 0x53])));
        assert!(!allowed(&req_write(0xA9, &[4, 0x51])), "debounce stays vendor-only");
        assert!(!allowed(&req_write(A_RATE, &[16, 0x45])), "no 2000 Hz");
        assert!(allowed(&req_write(A_DPI + 4, &stage_record(800, 0).unwrap())));
        assert!(!allowed(&req_write(A_DPI + 2, &stage_record(800, 0).unwrap())));
        for cmd in [0x01u8, 0x05, 0x09, 0x0B, 0x0D, 0x0E, 0x0F] {
            let mut f = req_battery();
            f[1] = cmd;
            f[16] = check(&f[..16]);
            assert!(!allowed(&f), "{cmd:02X}");
        }
    }

    #[test]
    fn parse_and_apply_with_read_back() {
        let (cx, st) = ctx();
        let mut d = driver();
        d.read_all(&cx);
        let s = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage), (4, 4, 2));
        assert_eq!(&s.dpi[..4], &[400, 800, 1600, 3200]);
        assert_eq!(s.extras.get("lod"), Some(&1));
        assert_eq!(st.lock().unwrap().battery.as_ref().unwrap().percent, Some(77));
        let mut new = s.clone();
        new.rate_idx = 2;
        new.dpi[2] = 2000;
        new.extras.insert("lod".into(), 2);
        d.apply_settings(&cx, new).unwrap();
        let got = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!((got.rate_idx, got.dpi[2], got.extras["lod"]), (2, 2000, 2));
        // only the three fields were written
        let writes: Vec<_> = d.sim.as_ref().unwrap().sent.iter().filter(|f| f[1] == WRITE).map(|f| f[4]).collect();
        assert_eq!(writes, vec![A_RATE as u8, (A_DPI + 8) as u8, A_LOD as u8]);
    }

    #[test]
    fn refused_write_is_rolled_back() {
        let (cx, st) = ctx();
        let mut d = driver();
        d.read_all(&cx);
        let s = st.lock().unwrap().settings.clone().unwrap();
        d.sim.as_mut().unwrap().keep = true;
        let mut new = s.clone();
        new.dpi[0] = 1000;
        assert!(d.apply_settings(&cx, new).is_err());
        d.sim.as_mut().unwrap().keep = false;
        let mut stage = s.clone();
        stage.active_stage = 1;
        assert!(d.apply_settings(&cx, stage).unwrap_err().contains("stage aktif"));
        let mut fast = s;
        fast.rate_idx = 5;
        assert!(d.apply_settings(&cx, fast).is_err(), "no rate above 1000 Hz");
    }

    #[test]
    fn unknown_model_gets_basic_caps() {
        let mut d = driver();
        d.known = false;
        assert!(!d.model_known());
        let c = d.caps();
        assert!(!c.verified && !c.buttons && !c.macros && c.onboard.lighting.is_none() && !c.onboard.save_permanent);
        assert_eq!(c.onboard.profiles, 0);
        assert_eq!(d.family(), &[(VID, CMD_PAGE)]);
        assert!(RATES.iter().all(|&r| r < 8000));
    }

    #[test]
    fn unknown_model_keeps_its_dpi() {
        assert!(CAPS_BASIC.onboard.dpi_readonly && !CAPS.onboard.dpi_readonly);
        let (cx, st) = ctx();
        let mut d = driver();
        d.known = false;
        d.read_all(&cx);
        let s = st.lock().unwrap().settings.clone().unwrap();
        let mut new = s.clone();
        new.dpi[2] = 2000;
        new.extras.insert("lod".into(), 2);
        d.apply_settings(&cx, new).unwrap();
        let got = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!((got.dpi[2], got.extras["lod"]), (s.dpi[2], 2));
    }
}
