// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/roccat/kone-xp.ts, src/drivers/roccat/kone-xp-hid.ts
//! ROCCAT Kone XP (1E7D:2C8B, wired). Details and sources: docs/roccat-protocol.md.
//!
//! A different channel from the Kone Pro Air (driver::roccat): numbered feature reports on interface 3, vendor usage
//! page 0xFF01 / usage 1. The two drivers never open each other's collection (other PIDs, other usage pages).
//!
//! The settings record 0x06 (174 bytes with its report ID) answers for the profile selected last, so every read is
//! `SET 04 <profile> 80 00`, an ack poll on `GET 04` (every 150 ms until byte 1 is 01; 02 = error), then `GET 06`. A
//! record whose length byte, profile or checksum (16-bit sum of every byte but the last two, little-endian there) does
//! not fit is never used. Wispmouse reads and writes only the active profile (`GET 05`).
//!
//! A write is a patched copy of a fresh read of the active profile's 0x06 that changes only the stage mask (0x05), the
//! stage in use (0x06), the X words (0x07, DPI / 50) with the same value in the Y word (0x11) of a stage whose X
//! changes, the polling code (0x1d, 0 = 125 Hz .. 3 = 1000 Hz, measured) and the checksum. It goes out as `SET 06` with
//! the 173 bytes after the ID, the ack is polled, and the record is read back and compared byte for byte; on a mismatch
//! the record read before is written back. The mouse stores it at once.
//!
//! Sent, and only after the whitelist (`allowed_set` / `allowed_get`): SET 04 (settings select) and SET 06; GET 04, 05,
//! 06 and 09 (firmware). Never: SET 05 (profile switch, not proven), 07 (buttons), 08 (macros), **09 (factory reset)**,
//! 0a, 10, 12, 13.
//!
//! No `Driver::family`: the only reads that need no SET are 0x05 (4 bytes) and 0x09 (9 bytes), which do not prove the
//! 0x06 layout of an unknown model, and the Kone XP Air (2CB2 / 2CB6) is a different product (OpenMouse).

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Onboard};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings};

pub const VID: u16 = 0x1E7D;
pub const PID: u16 = 0x2C8B;
const PAGE: u16 = 0xFF01;
const USAGE: u16 = 0x0001;
const MODE_CABLE: &str = "Kabel USB";

const R_SELECT: u8 = 0x04;
const R_ACTIVE: u8 = 0x05;
const R_SETTINGS: u8 = 0x06;
const R_FIRMWARE: u8 = 0x09;
/// Byte 2 of a select: the settings record (0x90 = buttons, not used).
const SEL_SETTINGS: u8 = 0x80;
const ACK_OK: u8 = 0x01;
const ACK_ERR: u8 = 0x02;
/// konexp and ROCCAT Swarm wait this long after a SET before polling the ack; 20 polls, about 3 s.
const ACK_DELAY: Duration = Duration::from_millis(150);
const ACK_POLLS: u32 = 20;

const PROFILES: u8 = 5;
const STAGES: usize = 5;
const UNIT: u16 = 50;
const DPI_MIN: u16 = 50;
const DPI_MAX: u16 = 19000;
pub const SETTINGS_LEN: usize = 174;
/// Polling code = index: 0 = 125 Hz .. 3 = 1000 Hz (measured on FW 1.09; the Pro Air has the reverse order).
const RATES: [u16; 4] = [125, 250, 500, 1000];

// offsets in the 0x06 record (report ID at 0)
const O_LEN: usize = 0x01;
const O_PROFILE: usize = 0x02;
const O_MASK: usize = 0x05;
const O_ACTIVE: usize = 0x06;
const O_X: usize = 0x07;
const O_Y: usize = 0x11;
const O_POLL: usize = 0x1D;

/// The DPI button and profile button are not heard: the settings are read again at most this often.
const REFRESH_EVERY: Duration = Duration::from_secs(30);

pub static CAPS: Caps = Caps {
    id: "roccat-kone-xp",
    name: "ROCCAT Kone XP",
    models: &["ROCCAT Kone XP"],
    // OpenMouse tested it on Linux (hidraw / Chrome); Windows pads feature reports to the longest one (1043 bytes),
    // which was never tried on this mouse
    verified: false,
    settings: true,
    dpi_min: DPI_MIN,
    dpi_max: DPI_MAX,
    dpi_step: UNIT,
    rates_hz: &RATES,
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: STAGES as u8,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: false,
    extras: &[],
    reset: false,
    onboard: Onboard { stages_editable: true, ..super::NO_ONBOARD },
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &[(VID, PID)],
};

// ---------- codec ----------

/// Total length (report ID included) of the reports this driver reads.
fn report_len(id: u8) -> Option<usize> {
    match id {
        R_SELECT | R_ACTIVE => Some(4),
        R_SETTINGS => Some(SETTINGS_LEN),
        R_FIRMWARE => Some(9),
        _ => None,
    }
}

/// Reports whose byte 1 is a length field (not 0x04: there it is the ack status).
const LENGTH_BYTE: [u8; 3] = [R_ACTIVE, R_SETTINGS, R_FIRMWARE];

/// The full report (ID at byte 0) of a feature read. One byte short = the host stripped the ID. Longer = the host read
/// into a buffer of `requested` bytes (Chrome on Linux: 1043; Windows: the collection's longest feature report): the
/// report is cut to its own length, and for the reports with a length byte the mouse's echo of the requested length's
/// low byte is set back to the report's length (the value the checksum covers). Anything else is refused.
pub fn normalise(id: u8, bytes: &[u8], requested: usize) -> Result<Vec<u8>, String> {
    let total = report_len(id).ok_or_else(|| format!("report {id:02X} tidak dibaca driver ini"))?;
    if bytes.len() >= total {
        if bytes[0] != id {
            return Err(format!("report {id:02X} kembali sebagai {:02X}", bytes[0]));
        }
        let mut full = bytes[..total].to_vec();
        if (bytes.len() > total || requested > total) && LENGTH_BYTE.contains(&id) {
            let echo = [total as u8, (requested & 0xFF) as u8, (bytes.len() & 0xFF) as u8];
            if !echo.contains(&full[1]) {
                return Err(format!("report {id:02X} kembali dengan byte panjang {:02X}", full[1]));
            }
            full[1] = total as u8;
        }
        return Ok(full);
    }
    if bytes.len() + 1 == total {
        return Ok([&[id][..], bytes].concat());
    }
    Err(format!("report {id:02X} cuma {} byte", bytes.len()))
}

/// 16-bit sum of every byte except the last two (report ID included).
pub fn checksum(r: &[u8]) -> u16 {
    r[..r.len().saturating_sub(2)].iter().fold(0u32, |s, &b| s + b as u32) as u16
}

pub fn checksum_ok(r: &[u8]) -> bool {
    r.len() >= 3 && u16::from_le_bytes([r[r.len() - 2], r[r.len() - 1]]) == checksum(r)
}

fn with_checksum(mut r: Vec<u8>) -> Vec<u8> {
    let n = r.len();
    let sum = checksum(&r).to_le_bytes();
    r[n - 2..].copy_from_slice(&sum);
    r
}

/// Payload of `SET 04 <profile> 80 00` (selects the settings record of `profile`, 0-based).
pub fn select_payload(p: u8) -> [u8; 3] {
    [p, SEL_SETTINGS, 0x00]
}

/// Active profile (0-based) from report 0x05: `05 04 <profile> <xx>`.
pub fn parse_active(full: &[u8]) -> Option<u8> {
    (full.len() == 4 && full[0] == R_ACTIVE && full[1] == 4 && full[2] < PROFILES).then_some(full[2])
}

/// Firmware from report 0x09: byte 2 as a decimal number, 109 = "1.09".
pub fn parse_firmware(full: &[u8]) -> Option<String> {
    (full.len() == 9 && full[0] == R_FIRMWARE && full[1] == 9 && full[2] != 0).then(|| format!("{}.{:02}", full[2] / 100, full[2] % 100))
}

fn word(r: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([r[o], r[o + 1]])
}

/// A validated 0x06 record.
#[derive(Clone, Debug, PartialEq)]
pub struct Block {
    pub raw: Vec<u8>,
    /// 0-based
    pub profile: u8,
    /// Bit i = stage i switched on.
    pub mask: u8,
    /// 0-based slot of the stage in use.
    pub active: u8,
    /// X DPI per slot (0 = unset).
    pub x: [u16; STAGES],
    pub poll: u8,
}

/// Decodes a 0x06 record. Its length byte, checksum and profile (`expected`, the one selected) must fit.
pub fn parse_settings(full: &[u8], expected: Option<u8>) -> Result<Block, String> {
    if full.len() != SETTINGS_LEN || full[0] != R_SETTINGS || full[O_LEN] as usize != SETTINGS_LEN {
        return Err("panjang record setting tidak cocok".into());
    }
    if !checksum_ok(full) {
        return Err("checksum record setting salah".into());
    }
    let profile = full[O_PROFILE];
    if profile >= PROFILES || expected.is_some_and(|e| e != profile) {
        return Err(format!("record setting untuk profil {} datang, bukan untuk profil yang dipilih", profile + 1));
    }
    if full[O_ACTIVE] as usize >= STAGES {
        return Err("stage aktif di luar jangkauan".into());
    }
    let mut x = [0u16; STAGES];
    for (s, v) in x.iter_mut().enumerate() {
        let (wx, wy) = (word(full, O_X + s * 2), word(full, O_Y + s * 2));
        if wx > DPI_MAX / UNIT || wy > DPI_MAX / UNIT {
            return Err(format!("DPI stage {} di luar jangkauan", s + 1));
        }
        *v = wx * UNIT;
    }
    Ok(Block { raw: full.to_vec(), profile, mask: full[O_MASK], active: full[O_ACTIVE], x, poll: full[O_POLL] })
}

fn enabled(mask: u8) -> Vec<usize> {
    (0..STAGES).filter(|s| mask >> s & 1 == 1).collect()
}

/// The record as Settings: stage i of the window is the i-th slot switched on.
pub fn settings_of(b: &Block) -> Result<Settings, String> {
    let on = enabled(b.mask);
    if on.is_empty() {
        return Err("profil aktif di mouse belum berisi stage DPI".into());
    }
    if b.poll as usize >= RATES.len() {
        return Err(format!("kode polling {:02X} tidak dikenal", b.poll));
    }
    let mut dpi = [0u16; crate::protocol::STAGES];
    for (i, &s) in on.iter().enumerate() {
        dpi[i] = b.x[s];
    }
    Ok(Settings {
        rate_idx: b.poll + 1,
        dpi_count: on.len() as u8,
        // a stage in use that is switched off: shown as stage 1, kept unless the stages change
        active_stage: on.iter().position(|&s| s == b.active as usize).map_or(1, |p| p as u8 + 1),
        dpi,
        scroll_reversed: false,
        debounce_ms: 0,
        extras: Default::default(),
    })
}

/// A copy of `raw` (a validated 0x06) with the mask, the stage in use, the X words (and the Y word of a stage whose X
/// changes, as konexp does) and the polling code replaced; the checksum recomputed; every other byte kept.
pub fn patch(raw: &[u8], mask: u8, active: u8, x: &[u16; STAGES], poll: u8) -> Result<Vec<u8>, String> {
    if !(1..=0x1F).contains(&mask) {
        return Err("stage DPI harus 1 sampai 5".into());
    }
    if active as usize >= STAGES || mask >> active & 1 == 0 {
        return Err("stage aktif tidak menyala".into());
    }
    for (s, &d) in x.iter().enumerate() {
        let on = mask >> s & 1 == 1;
        if d % UNIT != 0 || d > DPI_MAX || (on && d < DPI_MIN) {
            return Err(format!("DPI stage {} harus {DPI_MIN}..{DPI_MAX} kelipatan {UNIT}", s + 1));
        }
    }
    if poll as usize >= RATES.len() {
        return Err("polling rate tidak valid".into());
    }
    let mut next = raw.to_vec();
    next[O_MASK] = mask;
    next[O_ACTIVE] = active;
    for (s, &d) in x.iter().enumerate() {
        let w = (d / UNIT).to_le_bytes();
        if word(&next, O_X + s * 2) != d / UNIT {
            next[O_X + s * 2..O_X + s * 2 + 2].copy_from_slice(&w);
            next[O_Y + s * 2..O_Y + s * 2 + 2].copy_from_slice(&w);
        }
    }
    next[O_POLL] = poll;
    Ok(with_checksum(next))
}

/// The record (with its ID) that turns `cur` (read as `b`) into `new`. Same stage count: the stages go into the slots
/// switched on now. Another count: stages 1..n go into slots 1..n (mask 2^n - 1); the X of a slot switched off stays.
pub fn plan(b: &Block, cur: &Settings, new: &Settings) -> Result<Vec<u8>, String> {
    let (mut mask, mut active, mut x) = (b.mask, b.active, b.x);
    let n = new.dpi_count as usize;
    if !(1..=STAGES).contains(&n) {
        return Err(format!("jumlah stage DPI harus 1..{STAGES}"));
    }
    if new.dpi_count != cur.dpi_count || new.active_stage != cur.active_stage || new.dpi[..n] != cur.dpi[..n] {
        if b.mask & !0x1F != 0 {
            return Err("mask stage di mouse punya bit di luar 5 stage, jadi tidak diubah".into());
        }
        let on = enabled(b.mask);
        let slots: Vec<usize> = if n == on.len() {
            on
        } else {
            mask = (1u8 << n) - 1;
            (0..n).collect()
        };
        for (i, &s) in slots.iter().enumerate() {
            x[s] = new.dpi[i];
        }
        let a = new.active_stage as usize;
        if !(1..=n).contains(&a) {
            return Err(format!("stage aktif harus 1..{n}"));
        }
        active = slots[a - 1] as u8;
    }
    let poll = if new.rate_idx != cur.rate_idx {
        if !(1..=RATES.len() as u8).contains(&new.rate_idx) {
            return Err("polling rate tidak valid".into());
        }
        new.rate_idx - 1
    } else {
        b.poll
    };
    patch(&b.raw, mask, active, &x, poll)
}

/// A 0x06 record (with its ID) the whitelist lets through.
fn record_ok(full: &[u8]) -> bool {
    let Ok(b) = parse_settings(full, None) else { return false };
    (1..=0x1F).contains(&b.mask)
        && b.mask >> b.active & 1 == 1
        && enabled(b.mask).iter().all(|&s| b.x[s] >= DPI_MIN)
        && (b.poll as usize) < RATES.len()
}

/// The only SETs this driver sends: the settings select and the settings record. Checked right before each one.
pub fn allowed_set(id: u8, data: &[u8]) -> bool {
    match id {
        R_SELECT => data.len() == 3 && data[0] < PROFILES && data[1] == SEL_SETTINGS && data[2] == 0,
        R_SETTINGS => data.len() == SETTINGS_LEN - 1 && record_ok(&[&[id][..], data].concat()),
        _ => false,
    }
}

/// The only GETs: ack, active profile, settings, firmware.
pub fn allowed_get(id: u8) -> bool {
    matches!(id, R_SELECT | R_ACTIVE | R_SETTINGS | R_FIRMWARE)
}

// ---------- driver ----------

pub struct KoneXp {
    dev: Option<hid::Device>,
    open: bool,
    next_refresh: Instant,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for KoneXp {
    fn default() -> Self {
        KoneXp {
            dev: None,
            open: false,
            next_refresh: Instant::now(),
            #[cfg(test)]
            sim: None,
        }
    }
}

impl KoneXp {
    fn opened(&self) -> bool {
        #[cfg(test)]
        if self.sim.is_some() {
            return true;
        }
        self.dev.is_some()
    }

    fn pause(&self, d: Duration) {
        #[cfg(test)]
        if self.sim.is_some() {
            return;
        }
        sleep(d);
    }

    /// GET of one whitelisted feature report, as the full report with its ID at byte 0.
    fn get(&mut self, id: u8) -> Result<Vec<u8>, String> {
        if !allowed_get(id) {
            return Err(format!("GET {id:02X} tidak ada di whitelist Kone XP"));
        }
        #[cfg(test)]
        if let Some(s) = &mut self.sim {
            let r = s.get(id)?;
            return normalise(id, &r, r.len());
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let r = dev.get_feature(id)?;
        normalise(id, &r, (dev.caps.feature_len as usize).max(r.len()))
    }

    /// SET of one whitelisted feature report (`data` without the ID).
    fn set(&mut self, id: u8, data: &[u8]) -> Result<(), String> {
        if !allowed_set(id, data) {
            return Err(format!("SET {id:02X} tidak ada di whitelist Kone XP"));
        }
        #[cfg(test)]
        if let Some(s) = &mut self.sim {
            return s.set(id, data);
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.set_feature(id, data)
    }

    /// Polls GET 04 after a SET: 01 done, 02 error, anything else (03 busy) again, at most ACK_POLLS times.
    fn wait_ack(&mut self) -> Result<(), String> {
        let mut last = 0;
        for _ in 0..ACK_POLLS {
            self.pause(ACK_DELAY);
            last = self.get(R_SELECT)?[1];
            match last {
                ACK_OK => return Ok(()),
                ACK_ERR => return Err("mouse menolak (status 02)".into()),
                _ => {}
            }
        }
        Err(format!("mouse tidak mengonfirmasi (status {last:02X})"))
    }

    fn active(&mut self) -> Result<u8, String> {
        parse_active(&self.get(R_ACTIVE)?).ok_or_else(|| "profil aktif tidak terbaca".into())
    }

    /// Select, ack, GET 06 of profile `p`, validated.
    fn read_block(&mut self, p: u8) -> Result<Block, String> {
        self.set(R_SELECT, &select_payload(p))?;
        self.wait_ack()?;
        parse_settings(&self.get(R_SETTINGS)?, Some(p))
    }

    fn read_now(&mut self) -> Result<(Block, Settings), String> {
        let p = self.active()?;
        let b = self.read_block(p)?;
        let s = settings_of(&b)?;
        Ok((b, s))
    }

    fn put(&self, cx: &Ctx, set: Settings) {
        cx.update(|s| {
            s.settings = Some(set);
            s.responding = true;
            s.error = None;
        });
    }

    /// Reads the active profile again; puts it in State when it changed (no popup).
    fn reread(&mut self, cx: &Ctx) -> Result<Settings, String> {
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let (_, set) = self.read_now()?;
        if cx.state().settings.as_ref() != Some(&set) {
            let s = set.clone();
            cx.update_event(|st| st.settings = Some(s), Event::Reread);
        }
        Ok(set)
    }
}

impl Driver for KoneXp {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        if !hid::pids_of(VID).contains(&PID) {
            return Connect::Absent;
        }
        let Some(path) = hid::find_collection(VID, PID, None, PAGE, Some(USAGE)) else { return Connect::Absent };
        match hid::Device::open_shared(&path) {
            Ok(d) => self.dev = Some(d),
            Err(e) => {
                cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
                return Connect::Failed;
            }
        }
        self.open = true;
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        cx.update(|s| {
            s.connected = true;
            s.responding = false;
            s.cable = true;
            s.battery_none = true;
            s.mode = Some(MODE_CABLE.into());
            s.error = None;
            s.firmware = Some(Firmware {
                name: CAPS.name.into(),
                receiver: String::new(),
                mouse: format!("{PID:04X}"),
                model: CAPS.name.into(),
                max_dpi: CAPS.dpi_max,
            });
        });
        Connect::Ok
    }

    fn is_open(&self) -> bool {
        self.open
    }

    fn release(&mut self) {
        self.dev = None;
        self.open = false;
    }

    fn plug_changed(&mut self) -> bool {
        !hid::pids_of(VID).contains(&PID)
    }

    fn read_all(&mut self, cx: &Ctx) {
        // firmware is cosmetic; the settings read decides
        let fw = self.get(R_FIRMWARE).ok().and_then(|r| parse_firmware(&r));
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        match self.read_now() {
            Ok((_, set)) => {
                self.put(cx, set);
                if let Some(fw) = fw {
                    cx.update(|s| {
                        if let Some(f) = s.firmware.as_mut() {
                            f.mouse = fw;
                        }
                    });
                }
            }
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    /// No battery. The worker's battery tick (only while the settings are known) is where the timed re-read runs.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if self.opened() && Instant::now() >= self.next_refresh {
            let _ = self.reread(cx);
        }
        None
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if !self.opened() {
            return Ok(None);
        }
        self.reread(cx).map(Some).map_err(|e| format!("Mouse tidak menjawab; tidak ada yang ditulis ({e})"))
    }

    /// The configuration collection has no input reports: nothing to read. An unplugged mouse shows in `plug_changed`.
    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let p = self.active().map_err(|e| format!("baca profil gagal: {e}"))?;
        let b = self.read_block(p).map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = settings_of(&b)?;
        check_settings(&CAPS, CAPS.dpi_max, &new, &cur)?;
        let next = plan(&b, &cur, &new)?;
        if next == b.raw {
            self.put(cx, cur);
            return Ok(());
        }
        // once the SET may have gone out, a failed ack does not tell what the mouse stored
        if let Err(e) = self.set(R_SETTINGS, &next[1..]).and_then(|_| self.wait_ack()) {
            return Err(format!("setting mungkin sudah terkirim tapi tidak terkonfirmasi ({e}); baca ulang mouse"));
        }
        let after = self.read_block(p);
        if let Ok(a) = &after {
            if a.raw == next {
                let set = settings_of(a)?;
                self.put(cx, set);
                return Ok(());
            }
        }
        let restored = self
            .set(R_SETTINGS, &b.raw[1..])
            .and_then(|_| self.wait_ack())
            .and_then(|_| self.read_block(p))
            .is_ok_and(|c| c.raw == b.raw);
        if let Ok((_, s)) = self.read_now() {
            self.put(cx, s);
        }
        Err(if restored {
            "read-back tidak cocok dengan yang ditulis; setting lama sudah dikembalikan".into()
        } else {
            "read-back tidak cocok dengan yang ditulis, dan mengembalikan setting lama tidak terkonfirmasi; baca ulang mouse".into()
        })
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    fn unhex(s: &str) -> Vec<u8> {
        (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
    }

    // captures/roccat-kone-xp/kone-xp-fw109-2026-12-05.json (one Kone XP, FW 1.09, report ID as byte 0)
    const CAP_05: &str = "05040102";
    const CAP_09: &str = "09096d660a4e000000";
    const CAP_06: [&str; 5] = [
        "06ae000606030008002600180020004000080010001800200040000100030903ff14000014ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff0000006414ff000000640164ff00000000000000000000000000cc21",
        "06ae010606010024001e00180020004000080010001800200040000000030401b70f000014ffff01006414ffff01006414ffff0e006414ffff0e006414ffff21006414ffff21006414ffff31006414ffff31006414ffff41006414fffa5d006414fff569006414fff569006414fff075006414fff075006414ffeb81006414ffeb81006414ffe68b006414ffe68b006414ffff50006414ffff5000640164fff40000008002000000000000002f3c",
        "06ae0200001f0108001000180020004000000000000000000000000000030a06ff0f000014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff0014ff0048ff000164fff4000000000000000000000000e733",
        "06ae0300000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000b700",
        "06ae0400000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000000b800",
    ];
    /// chrome-oversized-reads-2026-12-05.json: the logged prefix of the first 0x09 read (1043 bytes in all).
    const CHROME_09: &str = "09136d660a4e0000001e00180020004000080010001800200040000000030401b70f";

    fn rec(p: usize) -> Vec<u8> {
        unhex(CAP_06[p])
    }

    /// A Kone XP on its feature reports: five 0x06 records, select, ack, writes.
    pub struct Sim {
        pub records: Vec<Vec<u8>>,
        pub active: u8,
        selected: u8,
        ack: u8,
        /// Reads come back as Chrome / Windows return them: 1043 bytes, byte 1 = 0x13 on the length-byte reports.
        pub oversized: bool,
        /// The first N record writes are stored with another polling code.
        pub corrupt: u32,
        /// Record writes are answered with ack 02.
        pub ack_err: bool,
        pub record_writes: u32,
        /// Every SET: (report ID, data).
        pub sets: Vec<(u8, Vec<u8>)>,
    }

    impl Sim {
        pub fn new(active: u8) -> Sim {
            Sim {
                records: (0..5).map(rec).collect(),
                active,
                selected: active,
                ack: ACK_OK,
                oversized: false,
                corrupt: 0,
                ack_err: false,
                record_writes: 0,
                sets: Vec::new(),
            }
        }

        pub fn get(&mut self, id: u8) -> Result<Vec<u8>, String> {
            let r = match id {
                R_SELECT => vec![R_SELECT, self.ack, 0, 0],
                R_ACTIVE => vec![R_ACTIVE, 4, self.active, 2],
                R_SETTINGS => self.records[self.selected as usize].clone(),
                R_FIRMWARE => unhex(CAP_09),
                _ => return Err("get feature gagal".into()),
            };
            if !self.oversized {
                return Ok(r);
            }
            let mut b = vec![0x5A; 1043];
            b[..r.len()].copy_from_slice(&r);
            if id != R_SELECT {
                b[1] = 0x13;
            }
            Ok(b)
        }

        pub fn set(&mut self, id: u8, data: &[u8]) -> Result<(), String> {
            self.sets.push((id, data.to_vec()));
            match id {
                R_SELECT => {
                    self.selected = data[0];
                    self.ack = ACK_OK;
                }
                R_SETTINGS => {
                    self.record_writes += 1;
                    if self.ack_err {
                        self.ack = ACK_ERR;
                        return Ok(());
                    }
                    let mut full = [&[id][..], data].concat();
                    if self.record_writes <= self.corrupt {
                        full[O_POLL] ^= 1;
                        full = with_checksum(full);
                    }
                    let p = full[O_PROFILE] as usize;
                    self.records[p] = full;
                    self.ack = ACK_OK;
                }
                _ => return Err("set feature gagal".into()),
            }
            Ok(())
        }

        fn record_sets(&self) -> usize {
            self.sets.iter().filter(|(id, _)| *id == R_SETTINGS).count()
        }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(Default::default())), on_event: Box::new(|_, _| {}) }
    }

    fn driver(sim: Sim) -> KoneXp {
        KoneXp { sim: Some(sim), open: true, ..Default::default() }
    }

    fn sim(d: &KoneXp) -> &Sim {
        d.sim.as_ref().unwrap()
    }

    #[test]
    fn select_and_small_reports() {
        assert_eq!(select_payload(1), [0x01, 0x80, 0x00]);
        assert_eq!(parse_active(&unhex(CAP_05)), Some(1));
        assert_eq!(parse_active(&[0x05, 0x04, 0x07, 0x05]), None);
        assert_eq!(parse_firmware(&unhex(CAP_09)).as_deref(), Some("1.09"));
        // the ack as captured, and as an ID-stripped read
        assert_eq!(normalise(R_SELECT, &unhex("04010000"), 4).unwrap()[1], ACK_OK);
        assert_eq!(normalise(R_SELECT, &unhex("010000"), 3).unwrap()[1], ACK_OK);
    }

    #[test]
    fn captured_records_check_and_decode() {
        for p in 0..5 {
            assert!(checksum_ok(&rec(p)), "p{p}");
        }
        let b0 = parse_settings(&rec(0), Some(0)).unwrap();
        assert_eq!((b0.x, b0.mask, b0.active, b0.poll), ([400, 1900, 1200, 1600, 3200], 0b11, 0, 3));
        let s0 = settings_of(&b0).unwrap();
        assert_eq!((s0.dpi_count, &s0.dpi[..2], s0.active_stage, s0.rate_idx), (2, &[400, 1900][..], 1, 4));
        let s1 = settings_of(&parse_settings(&rec(1), Some(1)).unwrap()).unwrap();
        assert_eq!((s1.dpi_count, s1.dpi[0], s1.rate_idx), (1, 1800, 4));
        let s2 = settings_of(&parse_settings(&rec(2), Some(2)).unwrap()).unwrap();
        assert_eq!((s2.dpi_count, &s2.dpi[..5], s2.active_stage), (5, &[400, 800, 1200, 1600, 3200][..], 2));
        // the empty slot: decodes (125 Hz code) but holds no settings
        let b3 = parse_settings(&rec(3), Some(3)).unwrap();
        assert_eq!((b3.mask, b3.poll), (0, 0));
        assert!(settings_of(&b3).is_err());
        // stale, foreign or corrupted records are refused
        assert!(parse_settings(&rec(1), Some(0)).is_err());
        let mut bad = rec(1);
        bad[0x07] ^= 1;
        assert!(parse_settings(&bad, None).unwrap_err().contains("checksum"));
        let mut bad = rec(1);
        bad[1] = 0xAD;
        assert!(parse_settings(&bad, None).is_err());
    }

    #[test]
    fn reads_are_normalised() {
        let full = rec(1);
        assert_eq!(normalise(R_SETTINGS, &full, 174).unwrap(), full);
        assert_eq!(normalise(R_SETTINGS, &full[1..], 173).unwrap(), full, "ID stripped");
        assert!(normalise(R_SETTINGS, &full[2..], 172).is_err());
        let mut wrong = full.clone();
        wrong[0] = 0x07;
        assert!(normalise(R_SETTINGS, &wrong, 174).is_err());
        assert!(normalise(0x07, &[0; 125], 125).is_err(), "not read by this driver");
        // an oversized read: cut, byte 1 set back from the requested length's low byte, checksum still fits
        let mut big = vec![0x5A; 1043];
        big[..174].copy_from_slice(&full);
        big[1] = 0x13;
        let n = normalise(R_SETTINGS, &big, 1043).unwrap();
        assert_eq!(parse_settings(&n, Some(1)).unwrap(), parse_settings(&full, Some(1)).unwrap());
        big[1] = 0xFF;
        assert!(normalise(R_SETTINGS, &big, 1043).is_err(), "only the two values seen on hardware are repaired");
        // the same echo when the host returns the exact length but asked for more (Windows: the longest feature report)
        let mut echo = full.clone();
        echo[1] = 0x13;
        assert_eq!(normalise(R_SETTINGS, &echo, 1043).unwrap(), full);
        // Chrome's logged 0x09 read decodes like the exact one; the ack keeps its status byte
        let mut fw = vec![0u8; 1043];
        fw[..CHROME_09.len() / 2].copy_from_slice(&unhex(CHROME_09));
        assert_eq!(normalise(R_FIRMWARE, &fw, 1043).unwrap(), unhex(CAP_09));
        let mut ack = vec![0u8; 1043];
        ack[..4].copy_from_slice(&[0x04, 0x03, 0x00, 0x00]);
        assert_eq!(normalise(R_SELECT, &ack, 1043).unwrap()[1], 0x03);
    }

    /// kone-xp.test.ts: a stage patch changes only the mask, the stage in use, X/Y of the changed stage and the checksum.
    #[test]
    fn stage_and_polling_patches_match_openmouse() {
        let cur = rec(1);
        let b = parse_settings(&cur, Some(1)).unwrap();
        let next = patch(&cur, 0x03, 1, &[1800, 1550, 1200, 1600, 3200], b.poll).unwrap();
        assert!(checksum_ok(&next) && next.len() == SETTINGS_LEN);
        let changed: Vec<usize> = (0..next.len()).filter(|&i| next[i] != cur[i]).collect();
        assert!(changed.iter().all(|i| [0x05, 0x06, 0x09, 0x0a, 0x11, 0x12, 0x13, 0x14, 0xac, 0xad].contains(i)), "{changed:x?}");
        assert_eq!((word(&next, O_X + 2), word(&next, O_Y + 2)), (31, 31), "a written X sets the same Y");
        assert_eq!(word(&next, O_Y), 8, "the stale factory Y (400) behind X 1800 is kept");
        // polling 125 Hz: only 0x1d and the checksum
        let next = patch(&cur, b.mask, b.active, &b.x, 0).unwrap();
        let changed: Vec<usize> = (0..next.len()).filter(|&i| next[i] != cur[i]).collect();
        assert!(changed.iter().all(|&i| i == O_POLL || i >= 0xAC), "{changed:x?}");
        assert_eq!(parse_settings(&next, Some(1)).unwrap().poll, 0);
        // patches the mouse must not get
        assert!(patch(&cur, 0, 0, &b.x, 3).is_err());
        assert!(patch(&cur, 0x20, 0, &b.x, 3).is_err());
        assert!(patch(&cur, 0x01, 1, &b.x, 3).is_err(), "stage in use not on");
        assert!(patch(&cur, 0x01, 0, &[1825, 0, 0, 0, 0], 3).is_err());
        assert!(patch(&cur, 0x01, 0, &[19050, 0, 0, 0, 0], 3).is_err());
        assert!(patch(&cur, 0x03, 0, &[1800, 0, 0, 0, 0], 3).is_err(), "a stage switched on needs a DPI");
        assert!(patch(&cur, 0x01, 0, &[1800, 0, 0, 0, 0], 3).is_ok(), "a stage switched off may stay unset");
        assert!(patch(&cur, 0x01, 0, &b.x, 4).is_err(), "polling code 4");
    }

    #[test]
    fn plan_from_settings() {
        let b = parse_settings(&rec(0), Some(0)).unwrap();
        let cur = settings_of(&b).unwrap();
        assert_eq!(plan(&b, &cur, &cur).unwrap(), b.raw, "nothing changed");
        let mut n = cur.clone();
        n.dpi[1] = 2000;
        let next = plan(&b, &cur, &n).unwrap();
        assert_eq!((word(&next, O_X + 2), word(&next, O_Y + 2), word(&next, O_X)), (40, 40, 8));
        // three stages: mask 07, slot 3 takes the new value
        let mut n = cur.clone();
        n.dpi_count = 3;
        n.dpi[2] = 2400;
        n.active_stage = 3;
        let next = plan(&b, &cur, &n).unwrap();
        assert_eq!((next[O_MASK], next[O_ACTIVE], word(&next, O_X + 4)), (0x07, 2, 48));
        let mut n = cur.clone();
        n.rate_idx = 2;
        assert_eq!(plan(&b, &cur, &n).unwrap()[O_POLL], 1, "250 Hz");
    }

    #[test]
    fn whitelist_refuses_everything_else() {
        assert!(allowed_set(R_SELECT, &[0, 0x80, 0]) && allowed_set(R_SELECT, &[4, 0x80, 0]));
        assert!(!allowed_set(R_SELECT, &[5, 0x80, 0]), "profile 6");
        assert!(!allowed_set(R_SELECT, &[0, 0x90, 0]), "the button record: not used");
        assert!(!allowed_set(R_SELECT, &[0, 0x80, 0, 0]));
        assert!(allowed_set(R_SETTINGS, &rec(1)[1..]));
        assert!(!allowed_set(R_SETTINGS, &rec(3)[1..]), "an empty slot (mask 0)");
        let mut bad = rec(1);
        bad[O_POLL] = 4;
        assert!(!allowed_set(R_SETTINGS, &with_checksum(bad)[1..]), "polling code 4");
        let mut bad = rec(1);
        bad[O_X..O_X + 2].copy_from_slice(&381u16.to_le_bytes());
        assert!(!allowed_set(R_SETTINGS, &with_checksum(bad)[1..]), "19050 DPI");
        let mut bad = rec(1);
        bad[0x30] ^= 1;
        assert!(!allowed_set(R_SETTINGS, &bad[1..]), "wrong checksum");
        // never: profile switch, buttons, macros, factory reset, the rest
        for id in [0x00, 0x01, R_ACTIVE, 0x07, 0x08, R_FIRMWARE, 0x0A, 0x0D, 0x0E, 0x0F, 0x10, 0x11, 0x12, 0x13, 0xFF] {
            for data in [&[][..], &[0, 0, 0][..], &[4, 1, 5][..], &rec(1)[1..], &[0u8; 8][..]] {
                assert!(!allowed_set(id, data), "SET {id:02X}");
            }
        }
        assert!([R_SELECT, R_ACTIVE, R_SETTINGS, R_FIRMWARE].iter().all(|&id| allowed_get(id)));
        assert!([0x07, 0x08, 0x0F, 0x11, 0x00].iter().all(|&id| !allowed_get(id)));
        assert!(CAPS.rates_hz.iter().all(|&r| r < 8000) && !CAPS.buttons && !CAPS.onboard.save_permanent);
    }

    #[test]
    fn apply_writes_one_record_and_reads_it_back() {
        let cx = ctx();
        let mut d = driver(Sim::new(1));
        // `connect` has put the model's Firmware in State
        cx.update(|s| s.firmware = Some(crate::protocol::Firmware { name: CAPS.name.into(), receiver: String::new(), mouse: format!("{PID:04X}"), model: CAPS.name.into(), max_dpi: CAPS.dpi_max }));
        d.read_all(&cx);
        let st = cx.state();
        assert!(st.responding);
        assert_eq!(st.firmware.map(|f| f.mouse).as_deref(), Some("1.09"));
        assert_eq!(sim(&d).record_sets(), 0, "reading sends no record");
        let mut n = st.settings.unwrap();
        assert_eq!((n.dpi_count, n.dpi[0]), (1, 1800));
        n.rate_idx = 1;
        n.dpi[0] = 1600;
        d.apply_settings(&cx, n.clone()).unwrap();
        let s = sim(&d);
        assert_eq!(s.record_sets(), 1);
        let b = parse_settings(&s.records[1], Some(1)).unwrap();
        assert_eq!((b.poll, b.x[0]), (0, 1600));
        assert_eq!(cx.state().settings, Some(n));
        // the other profiles are untouched
        assert!((0..5).filter(|&p| p != 1).all(|p| s.records[p] == rec(p)));
        // the same again: no record
        d.apply_settings(&cx, cx.state().settings.unwrap()).unwrap();
        assert_eq!(sim(&d).record_sets(), 1);
    }

    #[test]
    fn oversized_reads_work_too() {
        let cx = ctx();
        let mut s = Sim::new(1);
        s.oversized = true;
        let mut d = driver(s);
        d.read_all(&cx);
        assert_eq!(cx.state().settings.map(|s| s.dpi[0]), Some(1800));
        let mut n = cx.state().settings.unwrap();
        n.rate_idx = 3;
        d.apply_settings(&cx, n).unwrap();
        assert_eq!(sim(&d).records[1][O_POLL], 2);
    }

    #[test]
    fn mismatch_is_written_back() {
        let cx = ctx();
        let mut s = Sim::new(1);
        s.corrupt = 1;
        let mut d = driver(s);
        d.read_all(&cx);
        let mut n = cx.state().settings.unwrap();
        n.rate_idx = 1;
        let e = d.apply_settings(&cx, n).unwrap_err();
        assert!(e.contains("dikembalikan"), "{e}");
        assert_eq!(sim(&d).records[1], rec(1));
        assert_eq!(sim(&d).record_sets(), 2);
    }

    #[test]
    fn unconfirmed_write_is_not_undone() {
        let cx = ctx();
        let mut s = Sim::new(1);
        s.ack_err = true;
        let mut d = driver(s);
        d.read_all(&cx);
        let mut n = cx.state().settings.unwrap();
        n.rate_idx = 1;
        let e = d.apply_settings(&cx, n).unwrap_err();
        assert!(e.contains("tidak terkonfirmasi"), "{e}");
        assert_eq!(sim(&d).record_sets(), 1, "no blind rollback");
        // invalid values send nothing
        let mut d = driver(Sim::new(1));
        d.read_all(&cx);
        let cur = cx.state().settings.unwrap();
        let edits: [fn(&mut Settings); 3] = [|n| n.dpi[0] = 19050, |n| n.dpi[0] = 425, |n| n.rate_idx = 5];
        for f in edits {
            let mut n = cur.clone();
            f(&mut n);
            assert!(d.apply_settings(&cx, n).is_err());
        }
        assert_eq!(sim(&d).record_sets(), 0);
    }
}
