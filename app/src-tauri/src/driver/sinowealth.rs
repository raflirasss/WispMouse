// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/sinowealth/index.ts, src/redragon/m690-pro.ts (M910-KS from @f9aa90b), src/drivers/redragon/m690-pro-hid.ts, src/aula/index.ts, src/leobog/{index,onboard}.ts, src/drivers/sinowealth-520/hid.ts, src/drivers/aula/hid.ts, src/drivers/leobog/hid.ts, src/drivers/royal-kludge/m30-hid.ts
//! SinoWealth (VID 0x258A) budget mice on [`budget::Engine`]:
//! - "bank framing" (usage page 0xFF00): Redragon M690 PRO and Cosmic Byte Kilonova 3335IC (258A:002E cable / 002F receiver),
//! - "sinowealth-520" (usage page 0xFF02, feature report 9): AULA SC380 Pro, LEOBOG GM3, Royal Kludge M30 (258A:0136 / 0138).
//!
//! Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/sinowealth/index.ts, src/redragon/m690-pro.ts,
//! src/drivers/redragon/m690-pro-hid.ts, src/aula/index.ts, src/leobog/{index,onboard}.ts,
//! src/drivers/sinowealth-520/hid.ts, src/drivers/aula/hid.ts, src/drivers/leobog/hid.ts, src/drivers/royal-kludge/m30-hid.ts.
//! See docs/sinowealth-protocol.md.
//!
//! The Glorious session's SinoWealth mice (258A:0033 / 0036 / 20xx / 8xxx / A3xx) never share a PID with these.

use std::collections::BTreeMap;

use super::budget::{self, gap, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_CABLE, MODE_DONGLE};
use super::{Caps, Onboard};
use crate::protocol::{stages, Battery, Settings, STAGES};

pub const VID: u16 = 0x258A;
const RATES: [u16; 4] = [125, 250, 500, 1000];

#[allow(clippy::too_many_arguments)]
const fn caps(
    id: &'static str,
    name: &'static str,
    models: &'static [&'static str],
    verified: bool,
    dpi: (u16, u16, u16),
    stages_n: u8,
    debounce: &'static [u8],
    battery: bool,
    ids: &'static [(u16, u16)],
) -> Caps {
    Caps {
        id,
        name,
        models,
        verified,
        settings: true,
        dpi_min: dpi.0,
        dpi_max: dpi.1,
        dpi_step: dpi.2,
        rates_hz: &RATES,
        debounce_max: if debounce.is_empty() { 0 } else { debounce[debounce.len() - 1] },
        debounce_opts: debounce,
        dpi_ranges: &[],
        max_stages: stages_n,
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

// =====================================================================================================================
// bank framing: M690 PRO / Kilonova
// =====================================================================================================================

const BANK_IDS: &[(u16, u16)] = &[(VID, 0x002E), (VID, 0x002F)];
const M690_LABELS: [u16; 24] =
    [250, 500, 800, 1000, 1200, 1500, 1750, 2000, 2250, 2400, 2750, 3000, 3200, 3500, 3750, 4000, 4500, 5000, 5500, 6000, 6500, 7000, 7500, 8000];
/// The Redragon M910-KS: the same bank and ids, told apart by the identify answer "2876"; two labels differ (750, 3250).
const M910_LABELS: [u16; 24] =
    [250, 500, 750, 1000, 1200, 1500, 1750, 2000, 2250, 2400, 2750, 3000, 3250, 3500, 3750, 4000, 4500, 5000, 5500, 6000, 6500, 7000, 7500, 8000];
const SETTINGS_LEN: usize = 154;
const BUTTONS_LEN: usize = 88;

pub static CAPS_BANK: Caps = caps(
    "sinowealth-bank",
    "SinoWealth (M690 PRO / Kilonova)",
    &["Redragon M690 PRO", "Redragon M910-KS", "Cosmic Byte Kilonova 3335IC"],
    false,
    (250, 16000, 50),
    6,
    &[],
    true,
    BANK_IDS,
);
static C_M690: Caps = caps("sinowealth-bank", "SinoWealth (M690 PRO / Kilonova)", &["Redragon M690 PRO"], true, (250, 8000, 50), 5, &[], true, BANK_IDS);
static C_M910: Caps = caps("sinowealth-bank", "SinoWealth (M690 PRO / Kilonova)", &["Redragon M910-KS"], false, (250, 8000, 50), 5, &[], true, BANK_IDS);
static C_KILO: Caps = caps("sinowealth-bank", "SinoWealth (M690 PRO / Kilonova)", &["Cosmic Byte Kilonova 3335IC"], false, (400, 16000, 100), 6, &[], true, BANK_IDS);

fn bank_allowed(x: &Xfer) -> bool {
    match x {
        // short commands: identify, link, status. Never 0x30 / 0x31 (macros).
        Xfer::Feature(5, d) => d.len() == 7 && matches!(d[0], 0x01 | 0x11 | 0x12 | 0x21 | 0x22 | 0x80 | 0x90) && d[1..].iter().all(|&b| b == 0),
        // block reads of the report-8 collection are GETs; the writes are settings and unchanged buttons only
        Xfer::Feature(8, d) => {
            d.len() == 519
                && d[1] == 0
                && d[3..7].iter().all(|&b| b == 0)
                && match (d[0], d[2]) {
                    (0x11 | 0x21, 0x92) => d[7] == 0x64 && d[SETTINGS_LEN - 3] == 0xA5 && d[SETTINGS_LEN - 2..].iter().all(|&b| b == 0),
                    (0x12 | 0x22, 0x50) => d[BUTTONS_LEN - 1] == 0xA5 && d[BUTTONS_LEN..].iter().all(|&b| b == 0),
                    _ => false,
                }
        }
        _ => false,
    }
}

fn bank_path_ok(c: &crate::hid::Collection, as_reply: bool) -> bool {
    // Windows splits the interface: report 5 (8-byte feature) and report 8 (520-byte feature) are separate paths
    if as_reply { c.feature_len >= 512 } else { c.feature_len == 8 }
}

pub static BANK_SPEC: Spec = Spec {
    brand: "SinoWealth",
    pages: &[(VID, 0xFF00, Some(1))],
    caps: &CAPS_BANK,
    basic: None,
    family: &[],
    allowed: bank_allowed,
    shared: false,
    reply: Some((0xFF00, Some(1))),
    rx_feature: &[8],
    path_ok: bank_path_ok,
};

#[derive(Clone, Copy, PartialEq)]
enum BankModel {
    M690,
    Kilonova,
}

pub struct Bank {
    model: Option<BankModel>,
    receiver: bool,
    /// M910-KS: the M690 bank with its own DPI labels.
    ks: bool,
}

impl Default for Bank {
    fn default() -> Self {
        Bank { model: None, receiver: false, ks: false }
    }
}

fn cmd5(l: &mut dyn Link, cmd: u8) -> Result<(), String> {
    l.send(&Xfer::Feature(5, vec![cmd, 0, 0, 0, 0, 0, 0]))?;
    gap(60);
    Ok(())
}

/// A bank (settings 0x11/0x21, buttons 0x12/0x22): request on report 5, answer on report 8. Retried up to 3 times.
fn bank_read(l: &mut dyn Link, cmd: u8, len: usize) -> Result<Vec<u8>, String> {
    let mut err = "mouse tidak menjawab".to_string();
    for attempt in 0..3 {
        if attempt > 0 {
            gap(150);
        }
        cmd5(l, cmd)?;
        let r = l.get_feature(8)?;
        if r.len() >= len && r[0] == 8 && r[1] == cmd && (len != SETTINGS_LEN || r[SETTINGS_LEN - 2] == 0xA5) {
            return Ok(r[..len].to_vec());
        }
        err = "balasan bank tidak cocok".into();
    }
    Err(err)
}

fn bank_write(l: &mut dyn Link, block: &[u8], trailer: bool) -> Result<(), String> {
    let mut f = vec![0u8; 520];
    f[..block.len()].copy_from_slice(block);
    f[3] = (block.len() - 8) as u8;
    if trailer {
        f[block.len()] = 0xA5;
    }
    l.send(&Xfer::Feature(8, f[1..].to_vec()))?;
    gap(200);
    Ok(())
}

impl Bank {
    fn cfg_cmd(&self) -> u8 {
        if self.receiver { 0x21 } else { 0x11 }
    }
    fn labels(&self) -> &'static [u16; 24] {
        if self.ks { &M910_LABELS } else { &M690_LABELS }
    }
    fn btn_cmd(&self) -> u8 {
        if self.receiver { 0x22 } else { 0x12 }
    }
}

fn bank_model(block: &[u8]) -> Option<BankModel> {
    match block.get(9)? {
        0x13 => Some(BankModel::M690),
        0x11 => Some(BankModel::Kilonova),
        _ => None,
    }
}

impl Proto for Bank {
    fn spec(&self) -> &'static Spec {
        &BANK_SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed {
            return None;
        }
        self.receiver = pid == 0x002F;
        l.drain().ok()?;
        // read-only: the settings bank of this connection; byte 9 names the model, anything else is refused
        let b = bank_read(l, self.cfg_cmd(), SETTINGS_LEN).ok()?;
        let m = bank_model(&b)?;
        self.model = Some(m);
        // read-only identify: only the M910-KS answers differently; no answer means M690 PRO, as OpenMouse does
        self.ks = m == BankModel::M690
            && cmd5(l, 0x01).is_ok()
            && l.get_feature(5).is_ok_and(|r| r.len() >= 6 && r[0] == 5 && r[1] == 0x01 && &r[2..6] == b"2876");
        let (name, caps) = match m {
            BankModel::M690 if self.ks => ("Redragon M910-KS", &C_M910),
            BankModel::M690 => ("Redragon M690 PRO", &C_M690),
            BankModel::Kilonova => ("Cosmic Byte Kilonova 3335IC", &C_KILO),
        };
        let (mode, cable) = if self.receiver { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: name.into(), caps, known: true, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        l.drain()?;
        let b = bank_read(l, self.cfg_cmd(), SETTINGS_LEN)?;
        let model = bank_model(&b).ok_or("model bank tidak dikenal")?;
        if Some(model) != self.model {
            return Err("mouse lain terhubung".into());
        }
        let rate_idx = match b[0x0a] & 0x0f {
            c @ 1..=4 => c,
            _ => KEEP,
        };
        let count = (b[0x0b] & 0x0f) as usize;
        let active = (b[0x0b] >> 4) as usize;
        let mut dpi = [0u16; STAGES];
        match model {
            BankModel::M690 => {
                if count != 5 || !(1..=5).contains(&active) {
                    return Err("stage bank M690 tidak dikenal".into());
                }
                for n in 0..5 {
                    let i = b[0x0d + 2 * n] as usize;
                    dpi[n] = *self.labels().get(i.wrapping_sub(1)).ok_or("kode DPI M690 tidak dikenal")?;
                }
            }
            BankModel::Kilonova => {
                if !(1..=6).contains(&count) || !(1..=count).contains(&active) {
                    return Err("stage bank Kilonova tidak dikenal".into());
                }
                for n in 0..count {
                    dpi[n] = (u16::from_le_bytes([b[0x0d + 2 * n], b[0x0e + 2 * n]]) + 1) * 100;
                }
            }
        }
        Ok(Settings { rate_idx, dpi_count: count as u8, active_stage: active as u8, dpi, scroll_reversed: false, debounce_ms: 0, extras: BTreeMap::new() })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let model = self.model.ok_or("model belum dikenal")?;
        l.drain()?;
        if self.receiver {
            // the receiver takes a write and reads it back while the mouse is off, but the mouse undoes it later
            cmd5(l, 0x80)?;
            if let Ok(r) = l.get_feature(5) {
                if r.len() >= 3 && r[0] == 5 && r[1] == 0x80 && r[2] == 0 {
                    return Err("mouse sedang mati/tidur; gerakkan mouse lalu coba lagi".into());
                }
            }
        }
        let orig = bank_read(l, self.cfg_cmd(), SETTINGS_LEN)?;
        let mut next = orig.clone();
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            next[0x0a] = (next[0x0a] & 0xf0) | new.rate_idx;
        }
        if new.active_stage != cur.active_stage {
            next[0x0b] = (new.active_stage << 4) | (next[0x0b] & 0x0f);
        }
        for n in 0..cur.dpi_count as usize {
            if new.dpi[n] == cur.dpi[n] {
                continue;
            }
            match model {
                BankModel::M690 => {
                    let i = self.labels().iter().position(|&x| x == new.dpi[n]).ok_or_else(|| format!("DPI {} tidak ada di daftar mouse ini", new.dpi[n]))?;
                    next[0x0d + 2 * n] = i as u8 + 1;
                }
                BankModel::Kilonova => {
                    let v = new.dpi[n] / 100 - 1;
                    next[0x0d + 2 * n] = v as u8;
                    next[0x0e + 2 * n] = (v >> 8) as u8;
                }
            }
        }
        if next == orig {
            return Ok(());
        }
        if model == BankModel::Kilonova {
            // the Kilonova's other bytes are not understood: only polling, active stage and the stage table may differ
            for i in 0..SETTINGS_LEN {
                let free = match i {
                    0x0a => 0x0f,
                    0x0b => 0xf0,
                    0x0d..=0x18 => 0xff,
                    _ => 0,
                };
                if (next[i] ^ orig[i]) & !free != 0 {
                    return Err("perubahan di luar byte yang dikenal ditolak".into());
                }
            }
            bank_write(l, &next, false)?;
        } else {
            // M690 PRO: the vendor app always rewrites both banks; the button bank goes back unchanged
            let buttons = bank_read(l, self.btn_cmd(), BUTTONS_LEN + 1).or_else(|_| bank_read(l, self.btn_cmd(), BUTTONS_LEN))?;
            bank_write(l, &next, false)?;
            bank_write(l, &buttons[..BUTTONS_LEN], true)?;
        }
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        cmd5(l, 0x90).ok()?;
        let r = l.get_feature(5).ok()?;
        if r.len() < 4 || r[0] != 5 || r[1] != 0x90 {
            return None;
        }
        if self.receiver {
            // while the receiver says the mouse is off, the value is its last one
            cmd5(l, 0x80).ok()?;
            let link = l.get_feature(5).ok()?;
            if !(link.len() >= 3 && link[1] == 0x80 && link[2] == 1) {
                return None;
            }
        }
        if r[2] & 1 == 1 {
            Some(Battery { percent: (r[3] <= 100).then_some(r[3]).filter(|&p| p > 0), charging: false, ..Battery::now() })
        } else {
            match r[3] {
                1 => Some(Battery { percent: None, charging: true, ..Battery::now() }),
                2 => Some(Battery { percent: Some(100), charging: false, ..Battery::now() }),
                _ => None,
            }
        }
    }
}

pub fn bank() -> Engine<Bank> {
    Engine::new(Bank::default())
}

// =====================================================================================================================
// sinowealth-520: AULA SC380 Pro / LEOBOG GM3 / Royal Kludge M30
// =====================================================================================================================

const IDS_520: &[(u16, u16)] = &[(VID, 0x0136), (VID, 0x0138)];
const GM3_DEBOUNCE: &[u8] = &[2, 4, 6, 8, 10, 12];
const BLOCK: usize = 400;

pub static CAPS_520: Caps = caps(
    "sinowealth-520",
    "SinoWealth (AULA / LEOBOG / Royal Kludge)",
    &["AULA SC380 Pro", "LEOBOG GM3", "Royal Kludge M30"],
    false,
    (100, 24000, 100),
    6,
    &[],
    false,
    IDS_520,
);
static C_GM3_W: Caps = caps("sinowealth-520", "SinoWealth (AULA / LEOBOG / Royal Kludge)", &["LEOBOG GM3"], true, (100, 24000, 100), 6, GM3_DEBOUNCE, true, IDS_520);
static C_GM3_C: Caps = caps("sinowealth-520", "SinoWealth (AULA / LEOBOG / Royal Kludge)", &["LEOBOG GM3"], true, (100, 24000, 100), 6, GM3_DEBOUNCE, false, IDS_520);
static C_AULA: Caps = caps("sinowealth-520", "SinoWealth (AULA / LEOBOG / Royal Kludge)", &["AULA SC380 Pro"], false, (100, 12000, 100), 6, &[], true, IDS_520);
static C_M30: Caps = caps("sinowealth-520", "SinoWealth (AULA / LEOBOG / Royal Kludge)", &["Royal Kludge M30"], false, (100, 24000, 100), 6, &[], false, IDS_520);
/// A mouse of this family whose model byte is not listed: DPI within the smallest limit (AULA's 12000).
static C_520_BASIC: Caps = caps("sinowealth-520", "SinoWealth (AULA / LEOBOG / Royal Kludge)", &["SinoWealth 520 (model belum dikenal)"], false, (100, 12000, 100), 6, &[], false, IDS_520);

/// Header of a report-9 frame (payload without the id): checksum, command, argument, 01, 00, length LE.
fn frame520(cmd: u8, arg: u8, len: u16, data: &[u8]) -> Vec<u8> {
    let mut p = vec![0u8; 519];
    p[1..7].copy_from_slice(&[cmd, arg, 1, 0, len as u8, (len >> 8) as u8]);
    p[7..7 + data.len()].copy_from_slice(data);
    p[0] = p[1..].iter().fold(0u8, |a, &b| a.wrapping_add(b));
    p
}

fn allowed520(x: &Xfer) -> bool {
    let Xfer::Feature(9, d) = x else { return false };
    if d.len() != 519 || d[0] != d[1..].iter().fold(0u8, |a, &b| a.wrapping_add(b)) {
        return false;
    }
    let len = d[5] as usize | (d[6] as usize) << 8;
    let rest_zero = |from: usize| d[7 + from..].iter().all(|&b| b == 0);
    match (d[1], d[2], d[3], d[4]) {
        // signature, link, battery, settings read: header only
        (0x05, 0x01, 1, 0) => len == 6 && rest_zero(0),
        (0x07, 0x00, 1, 0) => len == 1 && rest_zero(0),
        (0x09, 0x01, 1, 0) => len == 1 && rest_zero(0),
        (0x44, 0x00, 1, 0) => len == BLOCK && rest_zero(0),
        // the whole settings block back, marker intact; never the button table (01 00), macros (03 00) or the clock (0B 00)
        (0x04, 0x00, 1, 0) => len == BLOCK && d[7] == 0x64 && rest_zero(BLOCK),
        _ => false,
    }
}

pub static SPEC_520: Spec = Spec {
    brand: "SinoWealth",
    pages: &[(VID, 0xFF02, Some(2))],
    caps: &CAPS_520,
    basic: Some(&C_520_BASIC),
    family: &[(VID, 0xFF02)],
    allowed: allowed520,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: budget::any_path,
};

#[derive(Clone, Copy, PartialEq, Debug)]
enum M520 {
    Aula,
    Gm3,
    M30,
    Unknown,
}

pub struct Sw520 {
    model: M520,
    wireless: bool,
}

impl Default for Sw520 {
    fn default() -> Self {
        Sw520 { model: M520::Unknown, wireless: false }
    }
}

/// One report-9 exchange: SET, wait, GET; the answer must echo the command (a stale buffer may hold the last answer).
fn x520(l: &mut dyn Link, cmd: u8, arg: u8, len: u16, data: &[u8], wait: u64) -> Result<Vec<u8>, String> {
    for attempt in 0..3 {
        if attempt > 0 {
            gap(50);
        }
        l.send(&Xfer::Feature(9, frame520(cmd, arg, len, data)))?;
        gap(wait);
        let r = l.get_feature(9)?;
        // the id comes first; a stripped answer has the checksum first
        let b = if r.len() > 8 && r[0] == 9 { &r[..] } else { return Err("balasan report 9 terlalu pendek".into()) };
        if b.len() >= 8 + len as usize && b[2] == cmd && b[3] == arg && b[4] == 1 && b[5] == 0 {
            return Ok(b[8..8 + len as usize].to_vec());
        }
    }
    Err("mouse tidak menjawab".into())
}

fn model_of(code: u8) -> M520 {
    match code {
        0x2E => M520::Aula,
        0x22 => M520::Gm3,
        0x26 => M520::M30,
        _ => M520::Unknown,
    }
}

impl Sw520 {
    fn max_dpi(&self) -> u16 {
        match self.model {
            M520::Aula | M520::Unknown => 12000,
            M520::Gm3 | M520::M30 => 24000,
        }
    }
}

impl Proto for Sw520 {
    fn spec(&self) -> &'static Spec {
        &SPEC_520
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        l.drain().ok()?;
        // read-only signature: 04 00 00 00 00 <model>
        let d = x520(l, 0x05, 0x01, 6, &[], 30).ok()?;
        if d[..5] != [4, 0, 0, 0, 0] {
            return None;
        }
        self.wireless = pid == 0x0138;
        self.model = if listed { model_of(d[5]) } else { M520::Unknown };
        let (name, caps, known): (&str, &'static Caps, bool) = match self.model {
            // the SC380 Pro is only known behind its receiver
            M520::Aula if self.wireless => ("AULA SC380 Pro", &C_AULA, true),
            M520::Gm3 => ("LEOBOG GM3", if self.wireless { &C_GM3_W } else { &C_GM3_C }, true),
            M520::M30 => ("Royal Kludge M30", &C_M30, true),
            _ => {
                self.model = M520::Unknown;
                ("SinoWealth (model belum dikenal)", &C_520_BASIC, false)
            }
        };
        let (mode, cable) = if self.wireless { (MODE_DONGLE, false) } else { (MODE_CABLE, true) };
        Some(Ident { model: name.into(), caps, known, mode, cable })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        l.drain()?;
        let b = x520(l, 0x44, 0x00, BLOCK as u16, &[], 50)?;
        decode520(&b, self.model, self.max_dpi())
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        l.drain()?;
        let mut b = x520(l, 0x44, 0x00, BLOCK as u16, &[], 50)?;
        // never write a block that did not decode
        decode520(&b, self.model, self.max_dpi())?;
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            b[2] = if self.model == M520::Gm3 { new.rate_idx } else { (b[2] & 0xf0) | new.rate_idx };
        }
        if new.active_stage != cur.active_stage {
            b[3] = (new.active_stage << 4) | (b[3] & 0x0f);
        }
        for n in 0..cur.dpi_count as usize {
            if new.dpi[n] != cur.dpi[n] {
                let v = (new.dpi[n] / 100 - 1).to_le_bytes();
                // X and Y are written equal
                b[7 + 2 * n..9 + 2 * n].copy_from_slice(&v);
                b[27 + 2 * n..29 + 2 * n].copy_from_slice(&v);
            }
        }
        if self.model == M520::Gm3 && new.debounce_ms != cur.debounce_ms {
            let i = GM3_DEBOUNCE.iter().position(|&d| d == new.debounce_ms).ok_or("debounce harus 2..12 ms genap")?;
            b[5] = i as u8 + 1;
        }
        // the cable ignores a write sent right after the read answer
        gap(80);
        l.send(&Xfer::Feature(9, frame520(0x04, 0x00, BLOCK as u16, &b)))?;
        gap(250);
        Ok(())
    }

    fn battery(&mut self, l: &mut dyn Link) -> Option<Battery> {
        if !self.wireless || !matches!(self.model, M520::Gm3 | M520::Aula) {
            return None;
        }
        let link = x520(l, 0x07, 0x00, 1, &[], 30).ok()?;
        if link[0] != 1 {
            return None;
        }
        let p = x520(l, 0x09, 0x01, 1, &[], 30).ok()?[0];
        (p <= 100).then_some(Battery { percent: Some(p).filter(|&p| p > 0), charging: false, ..Battery::now() })
    }
}

fn decode520(b: &[u8], model: M520, max_dpi: u16) -> Result<Settings, String> {
    if b.len() < BLOCK || b[0] != 0x64 || (b[1] & 0x1f) != 0x18 {
        return Err("blok setting tidak dikenal".into());
    }
    let count = (b[3] & 0x0f) as usize;
    let active = (b[3] >> 4) as usize;
    if !(1..=6).contains(&count) || !(1..=count).contains(&active) {
        return Err("stage tidak dikenal".into());
    }
    let code = if model == M520::Gm3 { b[2] } else { b[2] & 0x0f };
    if !(1..=4).contains(&code) {
        return Err("kode polling tidak dikenal".into());
    }
    let mut dpi = [0u16; STAGES];
    for n in 0..count {
        let x = (u16::from_le_bytes([b[7 + 2 * n], b[8 + 2 * n]]) as u32 + 1) * 100;
        if x > max_dpi as u32 {
            return Err("DPI di luar batas model".into());
        }
        dpi[n] = x as u16;
    }
    let debounce_ms = if model == M520::Gm3 { GM3_DEBOUNCE.get((b[5] as usize).wrapping_sub(1)).copied().ok_or("debounce tidak dikenal")? } else { 0 };
    Ok(Settings { rate_idx: code, dpi_count: count as u8, active_stage: active as u8, dpi: stages_arr(dpi), scroll_reversed: false, debounce_ms, extras: BTreeMap::new() })
}

fn stages_arr(d: [u16; STAGES]) -> [u16; STAGES] {
    stages(d)
}

pub fn sw520() -> Engine<Sw520> {
    Engine::new(Sw520::default())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::testkit;
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    #[test]
    fn frames_match_openmouse_tests() {
        // signature read: 09 0D 05 01 01 00 06 00 ...
        let f = frame520(0x05, 0x01, 6, &[]);
        assert_eq!(&f[..8], &[0x0D, 0x05, 0x01, 0x01, 0x00, 0x06, 0x00, 0x00]);
        // settings read: checksum D6
        let f = frame520(0x44, 0x00, 400, &[]);
        assert_eq!(&f[..7], &[0xD6, 0x44, 0x00, 0x01, 0x00, 0x90, 0x01]);
        // link and battery
        assert_eq!(&frame520(0x07, 0x00, 1, &[])[..7], &[0x09, 0x07, 0x00, 0x01, 0x00, 0x01, 0x00]);
        assert_eq!(&frame520(0x09, 0x01, 1, &[])[..7], &[0x0C, 0x09, 0x01, 0x01, 0x00, 0x01, 0x00]);
        assert!(allowed520(&Xfer::Feature(9, frame520(0x44, 0, 400, &[]))));
    }

    #[test]
    fn whitelist_blocks_buttons_macros_clock_and_macro_banks() {
        for (c, a, n) in [(0x01u8, 0u8, 80u16), (0x03, 0, 100), (0x0B, 0, 14)] {
            assert!(!allowed520(&Xfer::Feature(9, frame520(c, a, n, &vec![0; n as usize]))), "{c:02X}");
        }
        // a block that lost its marker is not written
        assert!(!allowed520(&Xfer::Feature(9, frame520(0x04, 0, 400, &[0u8; 400]))));
        let mut good = [0u8; 400];
        good[0] = 0x64;
        assert!(allowed520(&Xfer::Feature(9, frame520(0x04, 0, 400, &good))));
        for c in [0x30u8, 0x31] {
            assert!(!bank_allowed(&Xfer::Feature(5, vec![c, 0, 0, 0, 0, 0, 0])));
        }
        assert!(bank_allowed(&Xfer::Feature(5, vec![0x01, 0, 0, 0, 0, 0, 0])));
        assert!(!bank_allowed(&Xfer::Feature(6, vec![1, 0, 0, 0, 0, 0, 0])));
    }

    fn block520(model: u8) -> Vec<u8> {
        let mut b = vec![0u8; BLOCK];
        b[0] = 0x64;
        b[1] = 0x18;
        b[2] = 4;
        b[3] = 0x35; // active 3, count 5
        b[5] = 2; // debounce index (GM3: 4 ms)
        for (n, d) in [400u16, 800, 1600, 3200, 6400].into_iter().enumerate() {
            let v = (d / 100 - 1).to_le_bytes();
            b[7 + 2 * n..9 + 2 * n].copy_from_slice(&v);
            b[27 + 2 * n..29 + 2 * n].copy_from_slice(&v);
        }
        let _ = model;
        b
    }

    struct Dev520 {
        block: Vec<u8>,
        model: u8,
        sent: Vec<u8>,
        last: Vec<u8>,
    }

    fn sim520(d: &Arc<Mutex<Dev520>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed520);
        let (a, b) = (d.clone(), d.clone());
        s.on_send = Box::new(move |x, _| {
            let mut d = a.lock().unwrap();
            let p = x.data().to_vec();
            d.sent.push(p[1]);
            let len = p[5] as usize | (p[6] as usize) << 8;
            let mut data: Vec<u8> = match p[1] {
                0x05 => vec![4, 0, 0, 0, 0, d.model],
                0x07 => vec![1],
                0x09 => vec![87],
                0x44 => d.block.clone(),
                0x04 => {
                    d.block = p[7..7 + len].to_vec();
                    vec![]
                }
                _ => vec![],
            };
            data.resize(len, 0);
            let mut r = vec![9, 0, p[1], p[2], 1, 0, p[5], p[6]];
            r.extend(data);
            r.resize(520, 0);
            d.last = r;
        });
        s.on_get = Box::new(move |_| b.lock().unwrap().last.clone());
        s
    }

    fn dev(model: u8) -> Arc<Mutex<Dev520>> {
        Arc::new(Mutex::new(Dev520 { block: block520(model), model, sent: vec![], last: vec![] }))
    }

    #[test]
    fn identify_520_by_model_signature() {
        for (code, pid, name, known) in [(0x22, 0x0136, "LEOBOG GM3", true), (0x26, 0x0138, "Royal Kludge M30", true), (0x2E, 0x0138, "AULA SC380 Pro", true), (0x2E, 0x0136, "", false), (0x55, 0x0138, "", false)] {
            let d = dev(code);
            let mut s = sim520(&d);
            let mut p = Sw520::default();
            let id = p.identify(&mut s, VID, pid, "", true).unwrap();
            assert_eq!(id.known, known, "{code:02X}");
            if known {
                assert_eq!(id.model, name);
            } else {
                budget::assert_basic(id.caps);
            }
            // only the read-only signature was sent
            assert_eq!(d.lock().unwrap().sent, vec![0x05]);
        }
        // not this protocol: the prefix is wrong
        let d = dev(0x22);
        d.lock().unwrap().model = 0x22;
        let mut s = sim520(&d);
        s.on_get = Box::new(|_| {
            let mut r = vec![9, 0, 5, 1, 1, 0, 6, 0, 9, 9, 9, 9, 9, 0x22];
            r.resize(520, 0);
            r
        });
        assert!(Sw520::default().identify(&mut s, VID, 0x0136, "", true).is_none());
    }

    #[test]
    fn gm3_reads_and_writes_whole_block() {
        let d = dev(0x22);
        let mut e = sw520();
        e.sim = Some(sim520(&d));
        e.proto = Sw520 { model: M520::Gm3, wireless: false };
        e.set_ident(testkit::ident("GM3", &C_GM3_C, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.rate_idx, cur.active_stage, cur.dpi_count, cur.debounce_ms), (4, 3, 5, 4));
        assert_eq!(&cur.dpi[..5], &[400, 800, 1600, 3200, 6400]);
        let mut new = cur.clone();
        new.dpi[1] = 1300;
        new.rate_idx = 3;
        new.active_stage = 2;
        new.debounce_ms = 8;
        e.apply_settings(&cx, new).unwrap();
        let b = d.lock().unwrap().block.clone();
        assert_eq!(b[2], 3);
        assert_eq!(b[3], 0x25);
        assert_eq!(b[5], 4);
        assert_eq!(u16::from_le_bytes([b[9], b[10]]), 12);
        assert_eq!(u16::from_le_bytes([b[29], b[30]]), 12, "X and Y are written equal");
        // the rest of the block is untouched
        assert_eq!(&b[43..], &block520(0x22)[43..]);
    }

    #[test]
    fn aula_keeps_high_nibble_and_checks_limit() {
        let d = dev(0x2E);
        d.lock().unwrap().block[2] = 0x34;
        let mut e = sw520();
        e.sim = Some(sim520(&d));
        e.proto = Sw520 { model: M520::Aula, wireless: true };
        e.set_ident(testkit::ident("AULA", &C_AULA, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.rate_idx = 1;
        e.apply_settings(&cx, new).unwrap();
        assert_eq!(d.lock().unwrap().block[2], 0x31);
        let mut bad = cur;
        bad.dpi[0] = 13000;
        assert!(e.apply_settings(&cx, bad).is_err());
        assert_eq!(d.lock().unwrap().sent.iter().filter(|&&c| c == 0x04).count(), 1, "the refused DPI wrote nothing");
    }

    #[test]
    fn undecodable_block_is_never_written() {
        let d = dev(0x22);
        d.lock().unwrap().block[0] = 0;
        let mut p = Sw520 { model: M520::Gm3, wireless: false };
        let mut s = sim520(&d);
        let cur = Settings { rate_idx: 4, dpi_count: 5, active_stage: 3, dpi: stages([400, 800, 1600, 3200, 6400]), scroll_reversed: false, debounce_ms: 4, extras: BTreeMap::new() };
        let mut new = cur.clone();
        new.rate_idx = 1;
        assert!(p.write(&mut s, &cur, &new).is_err());
        assert!(!d.lock().unwrap().sent.contains(&0x04));
    }

    #[test]
    fn gm3_battery_only_on_receiver() {
        let d = dev(0x22);
        let mut s = sim520(&d);
        let mut p = Sw520 { model: M520::Gm3, wireless: false };
        assert!(p.battery(&mut s).is_none());
        p.wireless = true;
        assert_eq!(p.battery(&mut s).unwrap().percent, Some(87));
    }

    // ----- bank framing -----

    struct BankDev {
        settings: Vec<u8>,
        buttons: Vec<u8>,
        pending: Vec<u8>,
        wrote: Vec<(u8, Vec<u8>)>,
        linked: bool,
        identity: [u8; 4],
    }

    fn settings_bank(cmd: u8, model: u8) -> Vec<u8> {
        let mut b = vec![0u8; 520];
        b[0] = 8;
        b[1] = cmd;
        b[8] = 0x64;
        b[9] = model;
        b[0x0a] = 4;
        b[SETTINGS_LEN - 2] = 0xA5;
        if model == 0x13 {
            b[0x0b] = 0x35;
            for (n, i) in [3u8, 5, 8, 10, 13].into_iter().enumerate() {
                b[0x0d + 2 * n] = i;
            }
        } else {
            b[0x0b] = 0x36;
            for (n, d) in [400u16, 800, 1600, 3200, 6400, 16000].into_iter().enumerate() {
                b[0x0d + 2 * n..0x0f + 2 * n].copy_from_slice(&(d / 100 - 1).to_le_bytes());
            }
        }
        b
    }

    fn sim_bank(d: &Arc<Mutex<BankDev>>) -> budget::Sim {
        let mut s = budget::Sim::new(bank_allowed);
        let (a, b) = (d.clone(), d.clone());
        s.on_send = Box::new(move |x, _| {
            let mut d = a.lock().unwrap();
            match x {
                Xfer::Feature(5, p) => {
                    d.pending = match p[0] {
                        0x11 | 0x21 => d.settings.clone(),
                        0x12 | 0x22 => d.buttons.clone(),
                        0x80 => vec![5, 0x80, d.linked as u8, 1, 0, 0, 0, 0],
                        0x90 => vec![5, 0x90, 0x11, 70, 0, 0, 0, 0],
                        0x01 => [&[5u8, 1][..], &d.identity, &[0, 0]].concat(),
                        _ => vec![],
                    };
                }
                Xfer::Feature(8, p) => {
                    let mut full = vec![8];
                    full.extend_from_slice(p);
                    d.wrote.push((p[0], full.clone()));
                    if p[0] & 0x0f == 1 {
                        let n = SETTINGS_LEN;
                        let mut s = full[..n].to_vec();
                        s[3] = 0;
                        s.resize(520, 0);
                        d.settings = s;
                    }
                }
                _ => {}
            }
        });
        s.on_get = Box::new(move |_| b.lock().unwrap().pending.clone());
        s
    }

    fn bank_dev(model: u8, receiver: bool) -> Arc<Mutex<BankDev>> {
        let cmd = if receiver { 0x21 } else { 0x11 };
        let mut buttons = vec![0u8; 520];
        buttons[0] = 8;
        buttons[1] = cmd + 1;
        buttons[10] = 0x11;
        Arc::new(Mutex::new(BankDev { settings: settings_bank(cmd, model), buttons, pending: vec![], wrote: vec![], linked: true, identity: *b"2945" }))
    }

    fn bank_engine(model: u8, receiver: bool) -> (Engine<Bank>, Arc<Mutex<BankDev>>) {
        let d = bank_dev(model, receiver);
        let mut e = bank();
        e.sim = Some(sim_bank(&d));
        let m = if model == 0x13 { BankModel::M690 } else { BankModel::Kilonova };
        e.proto = Bank { model: Some(m), receiver, ks: false };
        e.set_ident(testkit::ident("b", if model == 0x13 { &C_M690 } else { &C_KILO }, true));
        (e, d)
    }

    #[test]
    fn bank_identifies_by_byte_9() {
        for (model, name) in [(0x13u8, "Redragon M690 PRO"), (0x11, "Cosmic Byte Kilonova 3335IC")] {
            let d = bank_dev(model, true);
            let mut s = sim_bank(&d);
            let id = Bank::default().identify(&mut s, VID, 0x002F, "", true).unwrap();
            assert_eq!(id.model, name);
            assert!(!id.cable);
        }
        let d = bank_dev(0x55, true);
        let mut s = sim_bank(&d);
        assert!(Bank::default().identify(&mut s, VID, 0x002F, "", true).is_none());
        // an unlisted id is never claimed
        assert!(Bank::default().identify(&mut s, VID, 0x1234, "", false).is_none());
    }

    #[test]
    fn m910_ks_is_told_by_the_identify_answer_and_uses_its_labels() {
        let d = bank_dev(0x13, false);
        let mut s = sim_bank(&d);
        d.lock().unwrap().identity = *b"2876";
        let mut p = Bank::default();
        assert_eq!(p.identify(&mut s, VID, 0x002E, "", true).unwrap().model, "Redragon M910-KS");
        // label 3 is 750 here, 800 on the M690 PRO
        assert_eq!(p.read(&mut s).unwrap().dpi[0], 750);
        d.lock().unwrap().identity = *b"2945";
        assert_eq!(p.identify(&mut s, VID, 0x002E, "", true).unwrap().model, "Redragon M690 PRO");
        assert_eq!(p.read(&mut s).unwrap().dpi[0], 800);
    }

    #[test]
    fn m690_reads_labels_and_rewrites_both_banks() {
        let (mut e, d) = bank_engine(0x13, true);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!(&cur.dpi[..5], &[800, 1200, 2000, 2400, 3200]);
        assert_eq!((cur.rate_idx, cur.active_stage, cur.dpi_count), (4, 3, 5));
        let mut new = cur.clone();
        new.dpi[0] = 1000;
        new.rate_idx = 2;
        new.active_stage = 1;
        e.apply_settings(&cx, new).unwrap();
        let d = d.lock().unwrap();
        assert_eq!(d.settings[0x0d], 4);
        assert_eq!(d.settings[0x0a], 2);
        assert_eq!(d.settings[0x0b], 0x15);
        assert_eq!(d.wrote.iter().map(|w| w.0).collect::<Vec<_>>(), vec![0x21, 0x22], "settings then the unchanged buttons");
        let (_, btn) = &d.wrote[1];
        assert_eq!(btn[3], 0x50);
        assert_eq!(btn[BUTTONS_LEN], 0xA5);
        let (_, set) = &d.wrote[0];
        assert_eq!(set[3], 0x92);
    }

    #[test]
    fn m690_refuses_a_dpi_outside_the_label_list() {
        let (mut e, d) = bank_engine(0x13, false);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur;
        new.dpi[0] = 850;
        assert!(e.apply_settings(&cx, new).is_err());
        assert!(d.lock().unwrap().wrote.is_empty());
    }

    #[test]
    fn kilonova_writes_settings_only_within_known_bytes() {
        let (mut e, d) = bank_engine(0x11, true);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!(&cur.dpi[..6], &[400, 800, 1600, 3200, 6400, 16000]);
        let mut new = cur.clone();
        new.dpi[2] = 1800;
        new.rate_idx = 3;
        e.apply_settings(&cx, new).unwrap();
        let d = d.lock().unwrap();
        assert_eq!(d.wrote.len(), 1, "no button bank write on the Kilonova");
        assert_eq!(d.settings[0x0d + 4..0x0d + 6], (17u16).to_le_bytes());
        // everything else is as it was
        let orig = settings_bank(0x21, 0x11);
        for i in 0..SETTINGS_LEN {
            if ![0x0a, 0x0d + 4, 0x0d + 5, 3].contains(&i) {
                assert_eq!(d.settings[i], orig[i], "byte {i:#x}");
            }
        }
    }

    #[test]
    fn receiver_write_is_refused_while_the_mouse_is_off() {
        let (mut e, d) = bank_engine(0x11, true);
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        d.lock().unwrap().linked = false;
        let mut new = cur;
        new.rate_idx = 1;
        assert!(e.apply_settings(&cx, new).is_err());
        assert!(d.lock().unwrap().wrote.is_empty());
    }

    #[test]
    fn caps_are_consistent() {
        for c in [&CAPS_BANK, &C_M910, &C_M690, &C_KILO, &CAPS_520, &C_GM3_W, &C_GM3_C, &C_AULA, &C_M30, &C_520_BASIC] {
            assert!(c.rates_hz.iter().all(|&r| r <= 1000));
            assert_eq!(c.usb_ids.len(), 2);
        }
        budget::assert_basic(&C_520_BASIC);
        assert!(!C_GM3_C.battery && C_GM3_W.battery);
    }
}
