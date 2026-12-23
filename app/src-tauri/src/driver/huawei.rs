// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/huawei/index.ts, src/drivers/huawei/hid.ts
//! HUAWEI Wireless Mouse GT (cable 0x10A8 / 0x10B0, Bluetooth 0x10B1), VID 0x12D1. Protocol reverse-engineered from the
//! vendor app by OpenMouse (docs/huawei-protocol.md). OpenMouse tested 0x10A8 (cable) and 0x10B1 (Bluetooth) on
//! hardware; nothing here was tested on a real mouse, so `verified: false`.
//!
//! - transport: vendor collection (0xFF00 usage 1, report id 0 on the cable; 0xFF05 usage 1, report id 4 over Bluetooth,
//!   20 data bytes). Frame `[id] [0xC0 read | 0x40 write] [cmd] [len lo] [len hi] [payload]`. A read error answers
//!   `03 00 EC FA code`; a write is acknowledged with `EC AC` at bytes 5..6.
//! - identify (read-only): device info (`cmd 0 read` with key `27 34 42 51`); the product id in its reply (bytes 9..10)
//!   must be the id of the device that answered, else the device is left alone.
//! - settings: polling index (byte 12: 0 = 1000, 1 = 500, 2 = 250, 3 = 125 Hz, cable only), active DPI stage (byte 14)
//!   and five DPI stages (bytes 15..19, value / 100, 100..16000).
//!
//! Sent: device info read, battery read, DPI table write (`06`: stage, 1, d1..d5) / stage select (`06`: stage, 0 ...),
//! polling write (`04`), and the flash store (`60`, settings group only) from `save_to_mouse`. Never: factory reset
//! (`62`), part reset (`63`), pairing (`09`), firmware, and (not offered yet) buttons, lighting and macros.
//! VID 0x12D1 is Huawei's for every product: `family` only claims the two vendor pages and the info read must name the
//! very device that answered.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Limits, Onboard};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x12D1;
const READ: u8 = 0xC0;
const WRITE: u8 = 0x40;
const CMD_INFO: u8 = 0x00;
const CMD_POLLING: u8 = 0x04;
const CMD_DPI: u8 = 0x06;
const CMD_BATTERY: u8 = 0x0A;
const CMD_STORE: u8 = 0x60;
const INFO_KEY: [u8; 4] = [0x27, 0x34, 0x42, 0x51];
const WAIT: Duration = Duration::from_millis(1500);
const KEEP: u8 = 0;
const STAGE_COUNT: usize = 5;

/// Wire index -> Hz (0 is the fastest); the window's list is ascending.
const WIRE_RATES: [u16; 4] = [1000, 500, 250, 125];
const RATES: [u16; 4] = [125, 250, 500, 1000];

#[derive(Clone, Copy, PartialEq, Debug)]
enum Link {
    Cable,
    Bluetooth,
}

/// (pid, link, connection type, report id, usage page, verified by OpenMouse)
const DEVICES: &[(u16, Link, u8, u8, u16, bool)] = &[
    (0x10A8, Link::Cable, 0, 0, 0xFF00, true),
    (0x10B0, Link::Cable, 1, 0, 0xFF00, false),
    (0x10B1, Link::Bluetooth, 2, 4, 0xFF05, true),
];
const USB_IDS: [(u16, u16); 3] = [(VID, 0x10A8), (VID, 0x10B0), (VID, 0x10B1)];
const FAMILY: [(u16, u16); 2] = [(VID, 0xFF00), (VID, 0xFF05)];

const fn caps(name: &'static str, models: &'static [&'static str]) -> Caps {
    Caps {
        id: "huawei",
        name,
        models,
        verified: false,
        settings: true,
        dpi_min: 100,
        dpi_max: 16000,
        dpi_step: 100,
        rates_hz: &RATES,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: STAGE_COUNT as u8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras: &[],
        reset: false,
        // a model in no list has an unknown sensor: its DPI is shown, never written
        onboard: Onboard { settings_volatile: true, save_permanent: true, dpi_readonly: models.is_empty(), ..super::NO_ONBOARD },
        official_app: Some("HUAWEI Gaming"),
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &USB_IDS,
    }
}

pub static CAPS: Caps = caps("HUAWEI Wireless Mouse GT", &["HUAWEI Wireless Mouse GT"]);
/// A HUAWEI mouse answering the same info read whose id is in no list: DPI stages and polling only.
pub static CAPS_BASIC: Caps = caps("HUAWEI (model belum dikenal)", &[]);

// ---------- codec ----------

/// A frame as the vendor app builds it: report id first, 65 bytes (only `5 + payload` of them are sent).
pub fn frame(id: u8, dir: u8, cmd: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![id, dir, cmd, payload.len() as u8, (payload.len() >> 8) as u8];
    f.extend_from_slice(payload);
    f
}

pub fn info_request(id: u8) -> Vec<u8> {
    frame(id, READ, CMD_INFO, &INFO_KEY)
}
pub fn battery_request(id: u8) -> Vec<u8> {
    frame(id, READ, CMD_BATTERY, &[])
}
pub fn polling_request(id: u8, hz: u16) -> Result<Vec<u8>, String> {
    let i = WIRE_RATES.iter().position(|&r| r == hz).ok_or("polling rate tidak didukung")?;
    Ok(frame(id, WRITE, CMD_POLLING, &[i as u8]))
}
pub fn dpi_table_request(id: u8, stage: u8, dpi: &[u16; STAGE_COUNT]) -> Result<Vec<u8>, String> {
    if stage as usize >= STAGE_COUNT || dpi.iter().any(|&d| !(100..=16000).contains(&d) || d % 100 != 0) {
        return Err("DPI harus 100..16000 kelipatan 100".into());
    }
    let mut p = vec![stage, 1];
    p.extend(dpi.iter().map(|d| (d / 100) as u8));
    Ok(frame(id, WRITE, CMD_DPI, &p))
}
pub fn select_stage_request(id: u8, stage: u8) -> Vec<u8> {
    frame(id, WRITE, CMD_DPI, &[stage, 0, 0, 0, 0, 0, 0])
}
/// The flash store with only the settings group (DPI and polling).
pub fn store_request(id: u8, pid: u16) -> Vec<u8> {
    frame(id, WRITE, CMD_STORE, &[pid as u8, (pid >> 8) as u8, 1, 0, 0, 0, 0])
}

/// What may be sent. `saving` opens the store; `polling` is false over Bluetooth (the app disables it there).
pub fn allowed(f: &[u8], id: u8, saving: bool, polling: bool) -> bool {
    if f.len() < 5 || f[0] != id || f[3] as usize + 5 != f.len() || f[4] != 0 {
        return false;
    }
    let p = &f[5..];
    match (f[1], f[2]) {
        (READ, CMD_INFO) => p == INFO_KEY,
        (READ, CMD_BATTERY) => p.is_empty(),
        (WRITE, CMD_POLLING) => polling && p.len() == 1 && p[0] <= 3,
        (WRITE, CMD_DPI) => {
            p.len() == 7
                && p[0] < STAGE_COUNT as u8
                && match p[1] {
                    1 => p[2..].iter().all(|&d| (1..=160).contains(&d)),
                    0 => p[2..].iter().all(|&d| d == 0),
                    _ => false,
                }
        }
        (WRITE, CMD_STORE) => saving && p.len() == 7 && p[2] == 1 && p[3..].iter().all(|&b| b == 0),
        _ => false,
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub pid: u16,
    pub firmware: String,
    /// wire polling index
    pub polling: usize,
    pub active: u8,
    pub stages: [u16; STAGE_COUNT],
}

fn is_reply(req: &[u8], r: &[u8]) -> bool {
    r.len() >= 8 && r[0] == req[0] && r[1] == req[1] && r[2] == req[2]
}

/// A read error (`03 00 EC FA code` at bytes 3..7).
fn read_error(r: &[u8]) -> Option<u8> {
    (r.len() >= 8 && r[3] == 3 && r[4] == 0 && r[5] == 0xEC && r[6] == 0xFA).then(|| r[7])
}

fn version(r: &[u8], o: usize) -> String {
    r[o..o + 4].iter().enumerate().map(|(i, &d)| if i == 0 && d >= 0x80 { 8 } else { d }.to_string()).collect::<Vec<_>>().join(".")
}

pub fn decode_info(r: &[u8], conn_type: u8) -> Result<Info, String> {
    if let Some(c) = read_error(r) {
        return Err(format!("mouse menolak perintah (kode {c})"));
    }
    if r.len() < if conn_type == 1 { 29 } else { 20 } {
        return Err("jawaban info terpotong".into());
    }
    let mut stages = [0u16; STAGE_COUNT];
    for (i, s) in stages.iter_mut().enumerate() {
        *s = r[15 + i] as u16 * 100;
    }
    Ok(Info {
        pid: r[9] as u16 | (r[10] as u16) << 8,
        firmware: if conn_type == 1 { format!("{} / {}", version(r, 21), version(r, 25)) } else { version(r, 5) },
        polling: r[12] as usize,
        active: r[14],
        stages,
    })
}

pub fn decode_battery(r: &[u8]) -> Option<u8> {
    (r.len() > 11 && read_error(r).is_none() && r[2] == CMD_BATTERY && r[11] <= 100).then(|| r[11])
}

/// `ack` of a write: `EC AC` at bytes 5..6.
fn acked(r: &[u8]) -> bool {
    r.len() >= 8 && r[1] == WRITE && r[5] == 0xEC && r[6] == 0xAC
}

pub fn parse_settings(i: &Info) -> Settings {
    let mut dpi = [0u16; STAGES];
    dpi[..STAGE_COUNT].copy_from_slice(&i.stages);
    let hz = WIRE_RATES.get(i.polling).copied();
    Settings {
        rate_idx: hz.and_then(|h| RATES.iter().position(|&r| r == h)).map_or(KEEP, |p| p as u8 + 1),
        dpi_count: STAGE_COUNT as u8,
        active_stage: i.active.min(STAGE_COUNT as u8 - 1) + 1,
        dpi,
        scroll_reversed: false,
        debounce_ms: 0,
        extras: BTreeMap::new(),
    }
}

// ---------- driver ----------

pub struct Huawei {
    dev: Option<hid::Device>,
    pid: u16,
    link: Link,
    conn_type: u8,
    rid: u8,
    known: bool,
    saving: bool,
    present: Vec<u16>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for Huawei {
    fn default() -> Self {
        Huawei { dev: None, pid: 0, link: Link::Cable, conn_type: 0, rid: 0, known: true, saving: false, present: Vec::new(), #[cfg(test)] sim: None }
    }
}

impl Huawei {
    fn scan(&self) -> Vec<u16> {
        let ids = hid::present_ids();
        let mut out: Vec<u16> = USB_IDS.iter().filter(|id| ids.contains(id)).map(|id| id.1).collect();
        for (_, page) in FAMILY {
            for p in super::unlisted_mice(VID, page) {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
        }
        out
    }

    fn xfer(&mut self, f: &[u8]) -> Result<Vec<u8>, String> {
        if !allowed(f, self.rid, self.saving, self.link == Link::Cable) {
            return Err("perintah HUAWEI tidak ada di whitelist".into());
        }
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return Ok(sim.answer(f));
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; 80];
        while dev.read_timeout(&mut buf, 0)? > 0 {}
        dev.write_report(f[0], &f[1..])?;
        let end = Instant::now() + WAIT;
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
            if n == 0 {
                break;
            }
            if is_reply(f, &buf[..n]) {
                return Ok(buf[..n].to_vec());
            }
        }
        Err("HUAWEI tidak menjawab".into())
    }

    fn write(&mut self, f: &[u8]) -> Result<(), String> {
        let r = self.xfer(f)?;
        if acked(&r) { Ok(()) } else { Err(format!("mouse menolak tulisan (kode {})", r.get(7).copied().unwrap_or(0xFF))) }
    }

    fn info(&mut self) -> Result<Info, String> {
        let r = self.xfer(&info_request(self.rid))?;
        decode_info(&r, self.conn_type)
    }

    fn publish(&self, cx: &Ctx, i: &Info, ev: Event) {
        let set = parse_settings(i);
        let limits = Limits { rates_hz: (self.link == Link::Bluetooth).then(Vec::new), ..Default::default() };
        cx.update_event(
            |s| {
                s.settings = Some(set);
                s.limits = Some(limits);
                s.responding = true;
                s.error = None;
            },
            ev,
        );
    }

    fn open(&mut self, pid: u16) -> Result<Option<Info>, String> {
        let (link, ctype, rid, page, known) = match DEVICES.iter().find(|d| d.0 == pid) {
            Some(d) => (d.1, d.2, d.3, d.4, true),
            None => (Link::Cable, 0, 0, 0, false),
        };
        let pages: Vec<u16> = if known { vec![page] } else { vec![0xFF00, 0xFF05] };
        for page in pages {
            let Some(path) = hid::find_collection(VID, pid, None, page, Some(0x0001)) else { continue };
            let (rid, link) = if !known && page == 0xFF05 { (4, Link::Bluetooth) } else { (rid, link) };
            let dev = hid::Device::open(&path).map_err(|e| format!("gagal membuka HUAWEI: {e}"))?;
            self.dev = Some(dev);
            (self.pid, self.link, self.conn_type, self.rid, self.known, self.saving) = (pid, link, ctype, rid, known, false);
            // read-only identify: the info reply must name the device that answered
            match self.info() {
                Ok(i) if i.pid == pid => return Ok(Some(i)),
                _ => self.release(),
            }
        }
        Ok(None)
    }
}

impl Driver for Huawei {
    fn caps(&self) -> &'static Caps {
        if self.known { &CAPS } else { &CAPS_BASIC }
    }

    fn family(&self) -> &'static [(u16, u16)] {
        &FAMILY
    }

    fn model_known(&self) -> bool {
        self.known
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        if present.is_empty() {
            return Connect::Absent;
        }
        let mut last = None;
        for &pid in &present {
            match self.open(pid) {
                Ok(Some(i)) => {
                    self.present = present;
                    let (known, bt) = (self.known, self.link == Link::Bluetooth);
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = true;
                        s.cable = !bt;
                        s.mode = Some(if bt { "Bluetooth".into() } else { "Kabel USB".into() });
                        s.error = None;
                        s.unknown_model = !known;
                        s.firmware = Some(Firmware { name: "HUAWEI".into(), receiver: String::new(), mouse: i.firmware.clone(), model: if known { "Wireless Mouse GT".into() } else { "HUAWEI".into() }, max_dpi: 16000 });
                    });
                    return Connect::Ok;
                }
                Ok(None) => {}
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
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        match self.info() {
            Ok(i) => {
                let b = self.read_battery(cx);
                cx.update(|s| {
                    if b.is_some() {
                        s.battery = b;
                    }
                });
                self.publish(cx, &i, Event::Changed);
            }
            Err(e) => cx.update(|s| {
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<Battery> {
        let r = self.xfer(&battery_request(self.rid)).ok()?;
        decode_battery(&r).map(|p| Battery { percent: Some(p), charging: false, ..Battery::now() })
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let i = self.info().map_err(|e| format!("baca setting gagal: {e}"))?;
        self.publish(cx, &i, Event::Reread);
        Ok(Some(parse_settings(&i)))
    }

    fn pump(&mut self, _cx: &Ctx) {
        if let Some(dev) = self.dev.as_mut() {
            let mut buf = [0u8; 80];
            while dev.read_timeout(&mut buf, 0).is_ok_and(|n| n > 0) {}
        }
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let cur = self.info().map_err(|e| format!("baca setting gagal: {e}"))?;
        let shown = parse_settings(&cur);
        let caps = self.caps();
        let fix = |mut x: Settings| {
            if x.rate_idx == KEEP {
                x.rate_idx = 1;
            }
            x
        };
        check_settings(caps, caps.dpi_max, &fix(new.clone()), &fix(shown.clone()))?;
        let mut stages = cur.stages;
        if self.known {
            stages.copy_from_slice(&new.dpi[..STAGE_COUNT]);
        }
        let stage = new.active_stage - 1;
        let table_changed = stages != cur.stages;
        let rate_changed = new.rate_idx != KEEP && new.rate_idx != shown.rate_idx;
        if rate_changed && self.link == Link::Bluetooth {
            return Err("polling rate hanya berlaku lewat kabel".into());
        }
        if !table_changed && stage == cur.active && !rate_changed {
            self.publish(cx, &cur, Event::Changed);
            return Ok(());
        }
        // the writes run one after the other; a failure of any of them puts every earlier one back
        let first = if table_changed {
            dpi_table_request(self.rid, stage, &stages).and_then(|f| self.write(&f))
        } else if stage != cur.active {
            self.write(&select_stage_request(self.rid, stage))
        } else {
            Ok(())
        };
        let second = if first.is_ok() && rate_changed {
            polling_request(self.rid, RATES[new.rate_idx as usize - 1]).and_then(|f| self.write(&f))
        } else {
            Ok(())
        };
        let write_err = first.and(second).err();
        let got = self.info();
        let ok = write_err.is_none()
            && got.as_ref().is_ok_and(|g| {
                g.stages == stages && g.active == stage && (!rate_changed || WIRE_RATES.get(g.polling) == Some(&RATES[new.rate_idx as usize - 1]))
            });
        if ok {
            self.publish(cx, &got.unwrap(), Event::Changed);
            return Ok(());
        }
        // put the old table, stage and rate back
        let mut note = String::new();
        if table_changed {
            match dpi_table_request(self.rid, cur.active, &cur.stages) {
                Ok(f) => {
                    if let Err(e) = self.write(&f) {
                        note += &format!(". Tabel DPI lama gagal dikembalikan ({e})");
                    }
                }
                Err(_) => {
                    // the old table holds a stage the app never writes (0): only the active stage goes back
                    if let Err(e) = self.write(&select_stage_request(self.rid, cur.active)) {
                        note += &format!(". Stage aktif lama gagal dikembalikan ({e})");
                    }
                    note += ". Tabel DPI lama tidak bisa ditulis ulang oleh app";
                }
            }
        } else if stage != cur.active {
            if let Err(e) = self.write(&select_stage_request(self.rid, cur.active)) {
                note += &format!(". Stage aktif lama gagal dikembalikan ({e})");
            }
        }
        if rate_changed {
            let back = polling_request(self.rid, WIRE_RATES.get(cur.polling).copied().unwrap_or(1000)).and_then(|f| self.write(&f));
            if let Err(e) = back {
                note += &format!(". Polling lama gagal dikembalikan ({e})");
            }
        }
        if let Ok(i) = self.info() {
            self.publish(cx, &i, Event::Changed);
        }
        Err(match (write_err, got) {
            (Some(e), _) => format!("tulis setting gagal: {e}{note}"),
            (None, Ok(_)) => format!("mouse tidak menyimpan setting; dikembalikan{note}"),
            (None, Err(e)) => format!("read-back gagal: {e}{note}"),
        })
    }

    /// The flash store (`60`, settings group): only when the mouse still holds what State shows.
    fn save_to_mouse(&mut self, cx: &Ctx) -> Result<(), String> {
        let i = self.info()?;
        let shown = cx.state().settings.ok_or("setting belum terbaca")?;
        if parse_settings(&i) != shown {
            return Err("isi mouse berbeda dari yang tampil; baca ulang dulu".into());
        }
        self.backup(&i)?;
        self.saving = true;
        let r = self.write(&store_request(self.rid, self.pid));
        self.saving = false;
        r
    }
}

impl Huawei {
    fn backup(&self, i: &Info) -> Result<(), String> {
        let fail = |e: String| format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}");
        #[cfg(test)]
        if self.sim.is_some() {
            return Ok(());
        }
        let dir = super::CONFIG_DIR.get().ok_or_else(|| fail("folder config tidak ada".into()))?.join("mouse-backup");
        std::fs::create_dir_all(&dir).map_err(|e| fail(e.to_string()))?;
        let path = dir.join(format!("huawei-{:04X}-{}.txt", self.pid, crate::history::now()));
        std::fs::write(path, format!("{i:#?}")).map_err(|e| fail(e.to_string()))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// A mouse holding the info block; `stuck` ignores writes.
    pub struct Sim {
        pub info: Info,
        pub stuck: bool,
        /// A polling write is refused (no ack) while everything else works.
        pub refuse_polling: bool,
        pub sent: Vec<Vec<u8>>,
    }

    impl Sim {
        pub fn answer(&mut self, f: &[u8]) -> Vec<u8> {
            self.sent.push(f.to_vec());
            let mut r = vec![0u8; 65];
            r[..3].copy_from_slice(&f[..3]);
            match (f[1], f[2]) {
                (READ, CMD_INFO) => {
                    r[9] = self.info.pid as u8;
                    r[10] = (self.info.pid >> 8) as u8;
                    r[5..9].copy_from_slice(&[8, 0, 2, 8]);
                    r[12] = self.info.polling as u8;
                    r[14] = self.info.active;
                    for i in 0..STAGE_COUNT {
                        r[15 + i] = (self.info.stages[i] / 100) as u8;
                    }
                }
                (READ, CMD_BATTERY) => r[11] = 87,
                (WRITE, c) => {
                    r[5] = 0xEC;
                    r[6] = 0xAC;
                    if c == CMD_POLLING && self.refuse_polling {
                        r[5] = 0;
                    } else if !self.stuck {
                        let p = &f[5..];
                        match c {
                            CMD_DPI => {
                                self.info.active = p[0];
                                if p[1] == 1 {
                                    for i in 0..STAGE_COUNT {
                                        self.info.stages[i] = p[2 + i] as u16 * 100;
                                    }
                                }
                            }
                            CMD_POLLING => self.info.polling = p[0] as usize,
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
            r
        }
    }

    fn ctx() -> Ctx {
        Ctx { shared: Arc::new(Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) }
    }

    fn driver(link: Link) -> Huawei {
        let info = Info { pid: 0x10A8, firmware: "8.0.2.8".into(), polling: 0, active: 2, stages: [400, 800, 1600, 3200, 7600] };
        Huawei { link, rid: if link == Link::Bluetooth { 4 } else { 0 }, sim: Some(Sim { info, stuck: false, refuse_polling: false, sent: vec![] }), ..Default::default() }
    }

    #[test]
    fn frames_match_openmouse() {
        let f = info_request(0);
        assert_eq!(f, vec![0, 0xC0, 0, 4, 0, 0x27, 0x34, 0x42, 0x51]);
        assert_eq!(dpi_table_request(0, 2, &[400, 800, 1600, 3200, 7600]).unwrap(), vec![0, 0x40, 6, 7, 0, 2, 1, 4, 8, 16, 32, 76]);
        assert_eq!(select_stage_request(4, 1), vec![4, 0x40, 6, 7, 0, 1, 0, 0, 0, 0, 0, 0]);
        assert_eq!(polling_request(0, 500).unwrap(), vec![0, 0x40, 4, 1, 0, 1]);
        assert_eq!(store_request(0, 0x10A8), vec![0, 0x40, 0x60, 7, 0, 0xA8, 0x10, 1, 0, 0, 0, 0]);
        assert!(polling_request(0, 2000).is_err());
        assert!(dpi_table_request(0, 0, &[50, 800, 1600, 3200, 7600]).is_err());
    }

    #[test]
    fn whitelist_blocks_the_rest() {
        assert!(allowed(&info_request(0), 0, false, true));
        assert!(allowed(&battery_request(0), 0, false, true));
        assert!(!allowed(&info_request(4), 0, false, true));
        // store only from the button, polling not over Bluetooth
        assert!(!allowed(&store_request(0, 0x10A8), 0, false, true));
        assert!(allowed(&store_request(0, 0x10A8), 0, true, true));
        assert!(!allowed(&polling_request(4, 500).unwrap(), 4, false, false));
        // factory reset, part reset, pairing, lighting, button writes
        let key = [0x36, 0x31, 0x18, 0x38, 0x27, 0x98, 0x10, 0x94];
        assert!(!allowed(&frame(0, WRITE, 0x62, &key), 0, true, true));
        assert!(!allowed(&frame(0, WRITE, 0x63, &[0, 0x36, 0x31, 0x18, 0x38, 0x27, 0x98, 0x10, 0x94]), 0, true, true));
        assert!(!allowed(&frame(0, READ, 0x09, &[]), 0, true, true));
        assert!(!allowed(&frame(0, WRITE, 0x10, &[0; 15]), 0, true, true));
        assert!(!allowed(&frame(0, WRITE, 0x1A, &[1, 0xFF, 0, 0, 0, 0, 0]), 0, true, true));
        // a store that also saves lighting or buttons
        assert!(!allowed(&frame(0, WRITE, 0x60, &[0xA8, 0x10, 1, 1, 0, 0, 0]), 0, true, true));
    }

    #[test]
    fn decodes_info() {
        let mut r = vec![0u8; 65];
        r[..3].copy_from_slice(&[0, 0xC0, 0]);
        r[5..9].copy_from_slice(&[0x80, 0, 2, 8]);
        r[9] = 0xA8;
        r[10] = 0x10;
        r[12] = 1;
        r[14] = 2;
        r[15..20].copy_from_slice(&[4, 8, 16, 32, 76]);
        let i = decode_info(&r, 0).unwrap();
        assert_eq!((i.pid, i.firmware.as_str(), i.polling, i.active), (0x10A8, "8.0.2.8", 1, 2));
        let s = parse_settings(&i);
        assert_eq!((s.rate_idx, s.active_stage, s.dpi[4]), (3, 3, 7600));
        assert!(decode_info(&r[..10], 0).is_err());
        // a read error
        let mut e = vec![0u8; 65];
        e[..8].copy_from_slice(&[0, 0xC0, 0, 3, 0, 0xEC, 0xFA, 2]);
        assert!(decode_info(&e, 0).unwrap_err().contains("kode 2"));
        assert_eq!(decode_battery(&{ let mut b = vec![0u8; 65]; b[2] = 0x0A; b[11] = 100; b }), Some(100));
        assert_eq!(decode_battery(&{ let mut b = vec![0u8; 65]; b[2] = 0x0A; b[11] = 200; b }), None);
    }

    #[test]
    fn apply_writes_reads_back_and_rolls_back() {
        let cx = ctx();
        let mut d = driver(Link::Cable);
        d.read_all(&cx);
        assert_eq!(cx.state().battery.unwrap().percent, Some(87));
        let mut s = cx.state().settings.unwrap();
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx), (5, 3, 4));
        s.dpi[1] = 1200;
        s.active_stage = 2;
        s.rate_idx = 3;
        d.apply_settings(&cx, s.clone()).unwrap();
        let i = d.sim.as_ref().unwrap().info.clone();
        assert_eq!((i.stages[1], i.active, i.polling), (1200, 1, 1));
        // only an active-stage change selects without writing the table
        s.active_stage = 4;
        d.apply_settings(&cx, s.clone()).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().sent.iter().rev().find(|f| f[2] == CMD_DPI).unwrap()[6], 0);
        // no flash store from an apply
        assert!(d.sim.as_ref().unwrap().sent.iter().all(|f| f[2] != CMD_STORE));
        // out of range
        s.dpi[0] = 16100;
        assert!(d.apply_settings(&cx, s.clone()).is_err());
        // a mouse that ignores writes: the old table goes back
        d.sim.as_mut().unwrap().stuck = true;
        s.dpi[0] = 500;
        assert!(d.apply_settings(&cx, s).is_err());
    }

    #[test]
    fn failed_polling_puts_the_dpi_table_back() {
        let cx = ctx();
        let mut d = driver(Link::Cable);
        d.read_all(&cx);
        let before = d.sim.as_ref().unwrap().info.clone();
        let mut s = cx.state().settings.unwrap();
        s.dpi[1] = 1200;
        s.rate_idx = 3;
        d.sim.as_mut().unwrap().refuse_polling = true;
        let e = d.apply_settings(&cx, s).unwrap_err();
        assert!(e.contains("tulis setting gagal"), "{e}");
        let now = d.sim.as_ref().unwrap().info.clone();
        assert_eq!((now.stages, now.active, now.polling), (before.stages, before.active, before.polling));
    }

    #[test]
    fn an_old_table_with_a_zero_stage_still_restores_rate_and_stage() {
        let cx = ctx();
        let mut d = driver(Link::Cable);
        d.sim.as_mut().unwrap().info.stages = [400, 800, 0, 3200, 7600];
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[2] = 1600;
        s.rate_idx = 3;
        d.sim.as_mut().unwrap().stuck = true;
        let e = d.apply_settings(&cx, s).unwrap_err();
        assert!(e.contains("tidak bisa ditulis ulang"), "{e}");
        // the polling restore was still attempted after the table one
        let sent = &d.sim.as_ref().unwrap().sent;
        assert!(sent.iter().filter(|f| f[1] == WRITE && f[2] == CMD_POLLING).count() >= 2);
    }

    #[test]
    fn an_unknown_model_keeps_its_dpi() {
        assert!(CAPS_BASIC.onboard.dpi_readonly && !CAPS.onboard.dpi_readonly);
        let cx = ctx();
        let mut d = driver(Link::Cable);
        d.known = false;
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.dpi[1] = 1200;
        d.apply_settings(&cx, s).unwrap();
        assert!(d.sim.as_ref().unwrap().sent.iter().all(|f| !(f[1] == WRITE && f[2] == CMD_DPI)));
    }

    #[test]
    fn bluetooth_refuses_polling_and_save_needs_match() {
        let cx = ctx();
        let mut d = driver(Link::Bluetooth);
        d.read_all(&cx);
        let mut s = cx.state().settings.unwrap();
        s.rate_idx = 2;
        assert!(d.apply_settings(&cx, s).unwrap_err().contains("kabel"));
        assert_eq!(cx.state().limits.unwrap().rates_hz, Some(vec![]));
        d.save_to_mouse(&cx).unwrap();
        assert_eq!(d.sim.as_ref().unwrap().sent.iter().filter(|f| f[2] == CMD_STORE).count(), 1);
        cx.update(|st| st.settings.as_mut().unwrap().dpi[0] = 900);
        assert!(d.save_to_mouse(&cx).is_err());
        assert_eq!(d.sim.as_ref().unwrap().sent.iter().filter(|f| f[2] == CMD_STORE).count(), 1);
    }

    #[test]
    fn caps_are_consistent() {
        assert!(!CAPS.verified && CAPS.onboard.save_permanent && !CAPS_BASIC.buttons && !CAPS_BASIC.macros);
        assert_eq!(CAPS.usb_ids.len(), DEVICES.len());
        assert_eq!(Huawei::default().family(), &[(0x12D1, 0xFF00), (0x12D1, 0xFF05)]);
    }
}
