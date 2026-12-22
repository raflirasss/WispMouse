// Ported from OpenMouse (AGPL-3.0) @f9aa90b: src/glorious-sinowealth/index.ts, src/drivers/glorious/sinowealth-hid.ts, src/drivers/glorious/sinowealth-hid.test.ts
//! Original wired Glorious Model O / O- (258A:0036), Model D / D- (258A:0033) and Model O Eternal (3794:A000): the
//! generic SinoWealth mouse protocol (libratbag `driver-sinowealth.c`, OpenRGB). Never run on real hardware. Details:
//! docs/glorious-protocol.md.
//!
//! Vendor usage page 0xFF00. Feature report 5 (6 bytes with the id) takes a short command; `05 11` makes feature report
//! 4 (6 on "long" firmware) answer the profile 1 settings block, 123..167 bytes, which is written back whole on the same
//! report with its size in byte [3]. Debounce is its own command (`05 1A ms/2`, read with `05 1A 00`). Every write is
//! read back and put back when the mouse shows something else. The settings stay on the mouse, so there is no separate
//! permanent save.
//!
//! Sent: `05 11`, `05 1A`, and the settings block write. Never sent: other commands (firmware, profiles 2 and 3),
//! buttons, macros, firmware update.
//! 258A:0027 (an older Model O firmware) is shared with many other brands' mice and is not claimed.

use std::time::Instant;

use super::budget::{detect_caps, gap as pause, KEEP, MODE_CABLE};
use super::inno::{hex_text, save_backup};
use super::{check_settings, Caps, Connect, Ctx, Driver, Lighting, Onboard};
use crate::hid;
use crate::protocol::{Battery, Firmware, Light, Settings, STAGES};

const VID: u16 = 0x258A;
const VID_ETERNAL: u16 = 0x3794;
const IDS: &[(u16, u16)] = &[(VID, 0x0036), (VID, 0x0033), (VID_ETERNAL, 0xA000)];
const PAGE: u16 = 0xFF00;
const ID: &str = "glorious-sinowealth";

const REPORT_CMD: u8 = 5;
const REPORT_CONFIG: u8 = 4;
const REPORT_CONFIG_LONG: u8 = 6;
const CMD_CONFIG: u8 = 0x11;
const CMD_DEBOUNCE: u8 = 0x1A;
/// Settings block sizes, report id included.
const SIZE_MIN: usize = 123;
const SIZE_MAX: usize = 167;

const COMMAND_DELAY_MS: u64 = 60;
const READ_ATTEMPTS: u8 = 3;
const RETRY_MS: u64 = 150;
/// Reading right after a write returns zeros from offset 0x2C on (OpenRGB).
const SETTLE_MS: u64 = 300;
/// Bytes before this are the report header and its echo, not settings.
const SETTINGS_START: usize = 9;
/// The DPI button changes the active stage without telling anyone.
const REFRESH_SECS: u64 = 30;

// Offsets in the settings block, report id at [0].
const O_SENSOR: usize = 0x09;
const O_POLLING: usize = 0x0A; // low nibble rate code, bit 7: X and Y stored apart
const O_STAGES: usize = 0x0B; // low nibble stage count, high nibble active (1-based among the enabled)
const O_DISABLED: usize = 0x0C;
const O_DPI: usize = 0x0D; // 8 slots of 1 byte, or 2 (X, Y)
const O_EFFECT: usize = 0x35;
const O_CYCLE: usize = 0x36;
const O_STATIC: usize = 0x38;
const O_STATIC_COLOR: usize = 0x39; // red, blue, green
const O_RANDOM: usize = 0x54;
const O_WAVE: usize = 0x7C;
const O_BREATH: usize = 0x7D;
const O_BREATH_COLOR: usize = 0x7E;

const FX_OFF: u8 = 0x00;
const FX_CYCLE: u8 = 0x01;
const FX_STATIC: u8 = 0x02;
const FX_RANDOM: u8 = 0x05;
const FX_WAVE: u8 = 0x09;
const FX_BREATH: u8 = 0x0A;
/// What a mouse without LEDs reports.
const FX_NONE: u8 = 0xFF;

const RATES: [u16; 4] = [125, 250, 500, 1000];
const DEBOUNCE: [u8; 7] = [4, 6, 8, 10, 12, 14, 16];
const DPI_MIN: u16 = 400;
const DPI_STEP: u16 = 100;

const EFFECTS: &[(u8, &str)] =
    &[(FX_OFF, "Mati"), (FX_STATIC, "Statis"), (FX_CYCLE, "Pelangi"), (FX_RANDOM, "Breathing warna acak"), (FX_BREATH, "Bernapas"), (FX_WAVE, "Gelombang")];

const MODELS: &[&str] = &["Glorious Model O / O-", "Glorious Model D / D-", "Glorious Model O Eternal"];

const fn caps(max: u16, debounce: bool) -> Caps {
    Caps {
        id: ID,
        name: "Glorious",
        models: MODELS,
        verified: false,
        settings: true,
        dpi_min: DPI_MIN,
        dpi_max: max,
        dpi_step: DPI_STEP,
        rates_hz: &RATES,
        debounce_max: if debounce { 16 } else { 0 },
        debounce_opts: if debounce { &DEBOUNCE } else { &[] },
        dpi_ranges: &[],
        max_stages: 8,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: false,
        extras: &[],
        reset: false,
        onboard: Onboard { lighting: Some(Lighting { stage_colors: false, effects: EFFECTS, brightness: (1, 4), speed: (1, 3) }), ..super::NO_ONBOARD },
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: IDS,
    }
}

pub static CAPS: Caps = caps(12000, true);
static C_3360: Caps = caps(12000, false);
static C_3212: Caps = caps(7200, false);
static C_3212_D: Caps = caps(7200, true);
static C_3327: Caps = caps(10200, false);
static C_3327_D: Caps = caps(10200, true);
static C_3389: Caps = caps(16000, false);
static C_3389_D: Caps = caps(16000, true);
/// An unknown sensor: DPI bytes cannot be turned into DPI, so nothing is offered.
static C_UNKNOWN: Caps = detect_caps(ID, "Glorious", MODELS, false, IDS);

/// (highest DPI, what the stored byte is short of DPI / 100) by the sensor id at [9].
fn sensor(code: u8) -> Option<(u16, u16)> {
    match code {
        0x06 => Some((12000, 1)), // PMW3360
        0x08 => Some((7200, 0)),  // PMW3212
        0x0E => Some((10200, 1)), // PMW3327
        0x0F => Some((16000, 0)), // PMW3389
        _ => None,
    }
}

fn caps_for(code: u8, debounce: bool) -> &'static Caps {
    match (code, debounce) {
        (0x06, false) => &C_3360,
        (0x06, true) => &CAPS,
        (0x08, false) => &C_3212,
        (0x08, true) => &C_3212_D,
        (0x0E, false) => &C_3327,
        (0x0E, true) => &C_3327_D,
        (0x0F, false) => &C_3389,
        (0x0F, true) => &C_3389_D,
        _ => &C_UNKNOWN,
    }
}

fn model_name(id: (u16, u16)) -> &'static str {
    match id.1 {
        0x0036 => MODELS[0],
        0x0033 => MODELS[1],
        _ => MODELS[2],
    }
}

/// Every report this driver may send (`data` without the id).
fn allowed(id: u8, data: &[u8]) -> bool {
    match id {
        REPORT_CMD => {
            data.len() == 5 && data[2..] == [0, 0, 0] && (data[..2] == [CMD_CONFIG, 0] || (data[0] == CMD_DEBOUNCE && (data[1] == 0 || (2..=8).contains(&data[1]))))
        }
        REPORT_CONFIG | REPORT_CONFIG_LONG => {
            (SIZE_MIN..=SIZE_MAX).contains(&(data.len() + 1)) && data[0] == CMD_CONFIG && data[2] as usize == data.len() + 1 - 8
        }
        _ => false,
    }
}

fn xy(b: &[u8]) -> bool {
    b[O_POLLING] & 0x80 != 0
}

fn dpi_offset(b: &[u8], slot: usize) -> usize {
    O_DPI + if xy(b) { 2 } else { 1 } * slot
}

/// Enabled DPI slots in order; the active stage counts among these.
fn slots(b: &[u8]) -> Vec<usize> {
    (0..8).filter(|s| b[O_DISABLED] & (1 << s) == 0).collect()
}

fn decode(b: &[u8], debounce_ms: u8) -> Result<Settings, String> {
    let slots = slots(b);
    if slots.is_empty() {
        return Err("mouse melaporkan tidak ada stage DPI aktif".into());
    }
    let mut dpi = [0; STAGES];
    for (i, &slot) in slots.iter().enumerate() {
        dpi[i] = sensor(b[O_SENSOR]).map_or(0, |(_, off)| (b[dpi_offset(b, slot)] as u16 + off) * DPI_STEP);
    }
    let code = b[O_POLLING] & 0x0F;
    Ok(Settings {
        // the codes 1..4 are 125, 250, 500, 1000 Hz, the same order as RATES
        rate_idx: if (1..=4).contains(&code) { code } else { KEEP },
        dpi_count: slots.len() as u8,
        active_stage: (b[O_STAGES] >> 4).clamp(1, slots.len() as u8),
        dpi,
        scroll_reversed: false,
        debounce_ms,
        extras: Default::default(),
    })
}

/// Puts what differs between `cur` and `new` into the block; everything else stays as read.
fn edit(b: &mut [u8], cur: &Settings, new: &Settings) -> Result<(), String> {
    if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
        b[O_POLLING] = (b[O_POLLING] & 0xF0) | new.rate_idx;
    }
    let slots = slots(b);
    for (i, &slot) in slots.iter().enumerate() {
        if new.dpi[i] == cur.dpi[i] {
            continue;
        }
        let (max, off) = sensor(b[O_SENSOR]).ok_or("sensor mouse tidak dikenal; DPI tidak diubah")?;
        let v = new.dpi[i];
        if !(DPI_MIN..=max).contains(&v) || v % DPI_STEP != 0 {
            return Err(format!("DPI stage {} harus {DPI_MIN}..{max} kelipatan {DPI_STEP}", i + 1));
        }
        let raw = (v / DPI_STEP - off) as u8;
        let at = dpi_offset(b, slot);
        b[at] = raw;
        if xy(b) {
            b[at + 1] = raw;
        }
    }
    if new.active_stage != cur.active_stage {
        b[O_STAGES] = (new.active_stage << 4) | (b[O_STAGES] & 0x0F);
    }
    Ok(())
}

/// `check_settings` checks every stage; a stored value this driver would not write (below 400) must not block a change
/// of something else, so what stays as it is is checked as a valid placeholder.
fn for_check(new: &Settings, cur: &Settings) -> (Settings, Settings) {
    let (mut new, mut cur) = (new.clone(), cur.clone());
    for i in 0..STAGES {
        if new.dpi[i] == cur.dpi[i] {
            new.dpi[i] = DPI_MIN;
            cur.dpi[i] = DPI_MIN;
        }
    }
    if new.rate_idx == KEEP {
        new.rate_idx = 1;
    }
    (new, cur)
}

fn params_at(effect: u8) -> usize {
    match effect {
        FX_CYCLE => O_CYCLE,
        FX_STATIC => O_STATIC,
        FX_RANDOM => O_RANDOM,
        FX_WAVE => O_WAVE,
        _ => O_BREATH,
    }
}

/// Whether a block of `len` bytes has room for what an effect needs.
fn holds(len: usize, effect: u8) -> bool {
    match effect {
        FX_OFF => true,
        FX_WAVE => len > O_WAVE,
        FX_BREATH => len >= O_BREATH_COLOR + 3,
        _ => len >= O_STATIC_COLOR + 3,
    }
}

fn color_at(effect: Option<u8>) -> usize {
    if effect == Some(FX_BREATH) { O_BREATH_COLOR } else { O_STATIC_COLOR }
}

/// The light as the block stores it; None for a mouse without LEDs.
fn light_of(b: &[u8]) -> Option<Light> {
    if b[O_EFFECT] == FX_NONE {
        return None;
    }
    let effect = EFFECTS.iter().map(|e| e.0).find(|&e| e == b[O_EFFECT] && holds(b.len(), e));
    let params = effect.filter(|&e| e != FX_OFF).map(|e| b[params_at(e)]);
    let at = color_at(effect);
    Some(Light {
        colors: vec![Some(format!("#{:02x}{:02x}{:02x}", b[at], b[at + 2], b[at + 1]))],
        effect,
        brightness: params.map(|p| p >> 4).filter(|v| (1..=4).contains(v)),
        speed: params.filter(|_| effect != Some(FX_STATIC)).map(|p| p & 0x0F).filter(|v| (1..=3).contains(v)),
    })
}

fn rgb(color: &str) -> Option<[u8; 3]> {
    let h = color.strip_prefix('#').filter(|h| h.len() == 6 && h.is_ascii())?;
    let v = u32::from_str_radix(h, 16).ok()?;
    Some([(v >> 16) as u8, (v >> 8) as u8, v as u8])
}

/// Puts the chosen light into the block. Ok(false) = the mouse already has it.
fn edit_light(b: &mut [u8], new: &Light) -> Result<bool, String> {
    let cur = light_of(b).ok_or("Mouse ini tidak melaporkan lampu.")?;
    let color = new.colors.first().cloned().flatten();
    let color_changed = color.as_deref().is_some_and(|c| Some(c.to_ascii_lowercase()) != cur.colors[0]);
    let differs = |new: Option<u8>, cur: Option<u8>| new.is_some() && new != cur;
    if !(differs(new.effect, cur.effect) || differs(new.brightness, cur.brightness) || differs(new.speed, cur.speed) || color_changed) {
        return Ok(false);
    }
    let effect = new.effect.or(cur.effect).ok_or("Pilih efek lampu dulu: yang tersimpan di mouse tidak dikenal.")?;
    if !EFFECTS.iter().any(|e| e.0 == effect) || !holds(b.len(), effect) {
        return Err("Efek ini tidak ada di mouse ini.".into());
    }
    let takes_color = effect == FX_STATIC || effect == FX_BREATH;
    if color_changed && !takes_color {
        return Err("Efek ini tidak memakai warna; pilih Statis atau Bernapas.".into());
    }
    if new.brightness.is_some_and(|v| !(1..=4).contains(&v)) || new.speed.is_some_and(|v| !(1..=3).contains(&v)) {
        return Err("Kecerahan atau kecepatan lampu di luar batas.".into());
    }
    let switching = Some(effect) != cur.effect;
    let before = b.to_vec();
    b[O_EFFECT] = effect;
    if effect != FX_OFF {
        let at = params_at(effect);
        // a newly chosen effect whose stored level is 0 would stay dark or frozen
        let level = |new: Option<u8>, stored: u8| new.unwrap_or(if switching && stored == 0 { 2 } else { stored });
        let bright = level(new.brightness, b[at] >> 4);
        let speed = if effect == FX_STATIC { 0 } else { level(new.speed, b[at] & 0x0F) };
        b[at] = (bright << 4) | speed;
        if let Some(c) = color.filter(|_| takes_color) {
            let [r, g, blue] = rgb(&c).ok_or("warna harus #rrggbb")?;
            let at = color_at(Some(effect));
            b[at..at + 3].copy_from_slice(&[r, blue, g]);
        }
    }
    Ok(b != before.as_slice())
}

/// The open collection.
trait Port: Send {
    fn set(&mut self, id: u8, data: &[u8]) -> Result<(), String>;
    fn get(&mut self, id: u8) -> Result<Vec<u8>, String>;
}

impl Port for hid::Device {
    fn set(&mut self, id: u8, data: &[u8]) -> Result<(), String> {
        self.set_feature(id, data)
    }
    fn get(&mut self, id: u8) -> Result<Vec<u8>, String> {
        self.get_feature(id)
    }
}

#[derive(Default)]
pub struct GloriousSinowealth {
    dev: Option<Box<dyn Port>>,
    id: (u16, u16),
    present: Vec<(u16, u16)>,
    /// Report that answered the settings request (4 or 6).
    report: u8,
    sensor: u8,
    /// Whether this mouse's debounce answer can be read (tried once per connection).
    debounce: bool,
    /// The block was saved to `mouse-backup` since the mouse was opened.
    saved: bool,
    /// Length of the settings block, fixed when the mouse was opened.
    size: Option<usize>,
    read_at: Option<Instant>,
}

impl GloriousSinowealth {
    fn port(&mut self) -> Result<&mut Box<dyn Port>, String> {
        self.dev.as_mut().ok_or_else(|| "mouse tidak terbuka".to_string())
    }

    fn send(&mut self, id: u8, data: &[u8]) -> Result<(), String> {
        if !allowed(id, data) {
            return Err("frame ditolak whitelist Glorious".into());
        }
        self.port()?.set(id, data)
    }

    fn command(&mut self, cmd: u8, arg: u8) -> Result<(), String> {
        self.send(REPORT_CMD, &[cmd, arg, 0, 0, 0])?;
        pause(COMMAND_DELAY_MS);
        Ok(())
    }

    /// The profile 1 settings block as the mouse returns it.
    fn read_block(&mut self) -> Result<Vec<u8>, String> {
        let mut last = String::new();
        for attempt in 0..READ_ATTEMPTS {
            if attempt > 0 {
                pause(RETRY_MS);
            }
            let id = self.report;
            match self.command(CMD_CONFIG, 0).and_then(|_| self.port()?.get(id)) {
                // after the probe only an answer of the same size: a shorter one written back would cut the block
                Ok(b) if b.len() >= SIZE_MIN && b[0] == id && b[1] == CMD_CONFIG && self.size.is_none_or(|n| n == b.len()) => return Ok(b),
                Ok(b) => last = format!("jawaban {} byte {:02X?}", b.len(), &b[..b.len().min(4)]),
                Err(e) => last = e,
            }
        }
        Err(format!("mouse tidak menjawab permintaan setting ({last})"))
    }

    fn read_debounce(&mut self) -> Option<u8> {
        self.command(CMD_DEBOUNCE, 0).ok()?;
        let r = self.port().ok()?.get(REPORT_CMD).ok()?;
        let ms = r.get(2)?.checked_mul(2)?;
        (r[0] == REPORT_CMD && r[1] == CMD_DEBOUNCE && DEBOUNCE.contains(&ms)).then_some(ms)
    }

    fn set_debounce(&mut self, ms: u8) -> Result<(), String> {
        self.command(CMD_DEBOUNCE, ms / 2)?;
        if self.read_debounce() != Some(ms) {
            return Err("mouse tidak menyimpan debounce baru".into());
        }
        Ok(())
    }

    /// Reads everything and shows it. Returns the block and the settings in it.
    fn read(&mut self, cx: &Ctx) -> Result<(Vec<u8>, Settings), String> {
        let block = self.read_block()?;
        let ms = if self.debounce { self.read_debounce().ok_or("debounce tidak terbaca")? } else { 0 };
        self.sensor = block[O_SENSOR];
        let settings = decode(&block, ms)?;
        let light = light_of(&block);
        self.read_at = Some(Instant::now());
        let shown = settings.clone();
        cx.update(|s| {
            s.settings = Some(shown);
            s.light = light;
            s.responding = true;
            s.battery = None;
            s.battery_none = true;
        });
        Ok((block, settings))
    }

    /// Keeps the block as the mouse held it before the first change since it was opened. No copy, no write.
    fn backup(&mut self, block: &[u8]) -> Result<(), String> {
        if !self.saved {
            save_backup(ID, None, "setting", serde_json::json!({ "config": hex_text(block) }))?;
            self.saved = true;
        }
        Ok(())
    }

    /// Sends a whole block (of its true size) with that size in the header.
    fn send_block(&mut self, block: &[u8]) -> Result<(), String> {
        let mut data = block[1..].to_vec();
        data[2] = (block.len() - 8) as u8;
        self.send(self.report, &data)?;
        pause(SETTLE_MS);
        Ok(())
    }

    /// Sends the old block again; true when the mouse reads back with it.
    fn restore_block(&mut self, before: &[u8]) -> bool {
        let _ = self.send_block(before);
        self.read_block().is_ok_and(|b| b.get(SETTINGS_START..) == before.get(SETTINGS_START..))
    }

    /// Writes `next`, reads it back and puts `before` back when the mouse holds something else.
    fn write_block(&mut self, before: &[u8], next: &[u8]) -> Result<(), String> {
        let r = self.send_block(next).and_then(|_| {
            let back = self.read_block()?;
            if back.get(SETTINGS_START..next.len()) != Some(&next[SETTINGS_START..]) {
                return Err("mouse tidak menyimpan setting yang diminta (dibaca ulang berbeda)".into());
            }
            Ok(())
        });
        r.map_err(|e| super::after_rollback(e, self.restore_block(before)))
    }

    /// A fresh block of a mouse that takes changes, cut to its true size.
    fn fresh_block(&mut self, cx: &Ctx) -> Result<(Vec<u8>, Settings), String> {
        let (block, settings) = self.read(cx).map_err(|e| format!("baca setting gagal: {e}"))?;
        if !self.caps().settings {
            return Err("Sensor mouse ini tidak dikenal, jadi tidak ada yang diubah.".into());
        }
        // the size goes into the write header: only an answer of its own length tells it, a padded one does not
        if block.len() > SIZE_MAX {
            return Err("Ukuran blok setting mouse tidak jelas, jadi tidak ada yang ditulis.".into());
        }
        Ok((block, settings))
    }

    fn after_change(&mut self, cx: &Ctx, r: Result<(), String>) -> Result<(), String> {
        match self.read(cx) {
            Ok(_) => r,
            Err(e) => r.and(Err(format!("baca ulang setting gagal: {e}"))),
        }
    }

    /// Takes a freshly opened collection when it answers the settings request.
    fn probe(&mut self, port: Box<dyn Port>, id: (u16, u16)) -> bool {
        self.dev = Some(port);
        self.id = id;
        self.size = None;
        for report in [REPORT_CONFIG, REPORT_CONFIG_LONG] {
            self.report = report;
            if let Ok(block) = self.read_block() {
                self.sensor = block[O_SENSOR];
                self.size = Some(block.len());
                self.debounce = self.read_debounce().is_some();
                self.saved = false;
                return true;
            }
        }
        self.dev = None;
        false
    }

    fn scan() -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        IDS.iter().copied().filter(|id| ids.contains(id)).collect()
    }
}

impl Driver for GloriousSinowealth {
    fn caps(&self) -> &'static Caps {
        if self.dev.is_some() { caps_for(self.sensor, self.debounce) } else { &CAPS }
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = Self::scan();
        let mut error = None;
        for &(vid, pid) in &present {
            for (path, _) in hid::find_named(vid, pid, PAGE, None) {
                match hid::Device::open_shared(&path) {
                    Ok(d) => {
                        if self.probe(Box::new(d), (vid, pid)) {
                            self.present = present.clone();
                            cx.update(|s| {
                                s.connected = true;
                                s.responding = false;
                                s.cable = true;
                                s.mode = Some(MODE_CABLE.into());
                                s.battery_none = true;
                                s.error = None;
                            });
                            return Connect::Ok;
                        }
                        error = Some("mouse tidak menjawab".into());
                    }
                    Err(e) => error = Some(e),
                }
            }
        }
        match error {
            Some(e) => {
                cx.update(|s| s.error = Some(format!("Mouse Glorious terdeteksi, tapi gagal dibuka: {e}")));
                Connect::Failed
            }
            None => Connect::Absent,
        }
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.read_at = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.dev.is_some() && self.present != Self::scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        let name = model_name(self.id);
        let fw = Firmware { name: name.into(), receiver: String::new(), mouse: String::new(), model: name.into(), max_dpi: self.caps().dpi_max };
        match self.read(cx) {
            Ok(_) => cx.update(|s| {
                s.firmware = Some(fw);
                s.error = None;
            }),
            Err(e) => cx.update(|s| {
                s.firmware = Some(fw);
                s.responding = false;
                s.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    /// No battery: the battery tick is where the settings are read again.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if self.read_at.is_none_or(|t| t.elapsed().as_secs() >= REFRESH_SECS) {
            if let Err(e) = self.read(cx) {
                cx.update(|s| s.error = Some(format!("baca setting gagal: {e}")));
            }
        }
        None
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        self.read(cx).map(|(_, s)| Some(s)).map_err(|e| format!("Mouse tidak menjawab; tidak ada yang ditulis ({e})"))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let (before, cur) = self.fresh_block(cx)?;
        let caps = self.caps();
        let (check_new, check_cur) = for_check(&new, &cur);
        check_settings(caps, caps.dpi_max, &check_new, &check_cur)?;
        let mut next = before.clone();
        edit(&mut next, &cur, &new)?;
        let debounce = (self.debounce && new.debounce_ms != cur.debounce_ms).then_some(new.debounce_ms);
        if next == before && debounce.is_none() {
            return Ok(());
        }
        self.backup(&before)?;
        let mut r = if next == before { Ok(()) } else { self.write_block(&before, &next) };
        if let (true, Some(ms)) = (r.is_ok(), debounce) {
            r = self.set_debounce(ms);
            if let Err(e) = r {
                let back = self.set_debounce(cur.debounce_ms).is_ok();
                let back = (next == before || self.restore_block(&before)) && back;
                r = Err(super::after_rollback(e, back));
            }
        }
        self.after_change(cx, r)
    }

    fn apply_light(&mut self, cx: &Ctx, new: &Light) -> Result<(), String> {
        let (before, _) = self.fresh_block(cx)?;
        let mut next = before.clone();
        if !edit_light(&mut next, new)? {
            return Ok(());
        }
        self.backup(&before)?;
        let r = self.write_block(&before, &next);
        self.after_change(cx, r)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::testkit;
    use std::sync::{Arc, Mutex};

    struct Mouse {
        /// The block as the mouse answers it, report id first.
        block: Vec<u8>,
        debounce: u8,
        last: u8,
        sent: Vec<(u8, Vec<u8>)>,
        stall_short: bool,
        /// Offsets a write leaves as they were.
        deaf: Vec<usize>,
        keep_debounce: bool,
    }

    struct Sim(Arc<Mutex<Mouse>>);

    impl Port for Sim {
        fn set(&mut self, id: u8, data: &[u8]) -> Result<(), String> {
            assert!(allowed(id, data), "not whitelisted: {id:02X} {data:02X?}");
            let mut m = self.0.lock().unwrap();
            m.sent.push((id, data.to_vec()));
            if id == REPORT_CMD {
                m.last = data[0];
                if data[0] == CMD_DEBOUNCE && data[1] != 0 && !m.keep_debounce {
                    m.debounce = data[1] * 2;
                }
            } else {
                for i in 1..m.block.len().min(data.len() + 1) {
                    if i != 3 && !m.deaf.contains(&i) {
                        m.block[i] = data[i - 1];
                    }
                }
            }
            Ok(())
        }
        fn get(&mut self, id: u8) -> Result<Vec<u8>, String> {
            let m = self.0.lock().unwrap();
            match id {
                REPORT_CONFIG => Ok(m.block.clone()),
                REPORT_CMD if !m.stall_short => Ok(vec![REPORT_CMD, m.last, m.debounce / 2, 0, 0, 0]),
                _ => Err("stall".into()),
            }
        }
    }

    /// The block of OpenMouse's tests: PMW3360, 1000 Hz, stages 400..10000 with the third active, static red.
    fn block(size: usize) -> Vec<u8> {
        let mut b = vec![0; size];
        b[..2].copy_from_slice(&[4, 0x11]);
        b[9] = 0x06;
        b[10] = 0x04;
        b[11] = (3 << 4) | 6;
        b[12] = 0b1100_0000;
        b[13..21].copy_from_slice(&[3, 7, 15, 31, 49, 99, 0x55, 0x55]);
        b[O_EFFECT] = FX_STATIC;
        b[O_STATIC] = 0x20;
        b[O_STATIC_COLOR..O_STATIC_COLOR + 3].copy_from_slice(&[0xFF, 0, 0]);
        if size > 0x80 {
            b[O_WAVE] = 0x22;
            b[O_BREATH] = 0x23;
            b[O_BREATH_COLOR..O_BREATH_COLOR + 3].copy_from_slice(&[0, 0, 0xFF]);
        }
        b
    }

    fn mouse(size: usize) -> Arc<Mutex<Mouse>> {
        Arc::new(Mutex::new(Mouse { block: block(size), debounce: 8, last: 0, sent: Vec::new(), stall_short: false, deaf: Vec::new(), keep_debounce: false }))
    }

    fn open(m: &Arc<Mutex<Mouse>>) -> GloriousSinowealth {
        let mut d = GloriousSinowealth::default();
        assert!(d.probe(Box::new(Sim(m.clone())), (VID, 0x0036)));
        d
    }

    /// Settings block writes sent so far.
    fn writes(m: &Arc<Mutex<Mouse>>) -> Vec<Vec<u8>> {
        m.lock().unwrap().sent.iter().filter(|s| s.0 == REPORT_CONFIG).map(|s| s.1.clone()).collect()
    }

    fn changed(a: &[u8], b: &[u8]) -> Vec<usize> {
        (0..a.len()).filter(|&i| a[i] != b[i]).collect()
    }

    #[test]
    fn reads_block_and_light() {
        let m = mouse(167);
        let mut d = open(&m);
        let (cx, st) = testkit::ctx();
        d.read_all(&cx);
        let st = st.lock().unwrap();
        let s = st.settings.as_ref().unwrap();
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms), (4, 6, 3, 8));
        assert_eq!(s.dpi[..6], [400, 800, 1600, 3200, 5000, 10000]);
        assert_eq!(st.light, Some(Light { colors: vec![Some("#ff0000".into())], effect: Some(FX_STATIC), brightness: Some(2), speed: None }));
        assert_eq!((d.caps().dpi_max, d.caps().debounce_max), (12000, 16));
    }

    #[test]
    fn writes_only_the_requested_bytes() {
        let m = mouse(167);
        let mut d = open(&m);
        let (cx, st) = testkit::ctx();
        d.read_all(&cx);
        let cur = st.lock().unwrap().settings.clone().unwrap();
        d.apply_settings(&cx, cur.clone()).unwrap();
        assert!(writes(&m).is_empty());

        let mut new = cur.clone();
        new.rate_idx = 3;
        new.dpi[1] = 900;
        d.apply_settings(&cx, new).unwrap();
        let after = m.lock().unwrap().block.clone();
        assert_eq!(changed(&block(167), &after), vec![O_POLLING, O_DPI + 1]);
        assert_eq!((after[O_POLLING], after[O_DPI + 1]), (3, 8));
        let w = writes(&m);
        assert_eq!((w.len(), w[0].len(), w[0][0], w[0][2]), (1, 166, CMD_CONFIG, 159));
    }

    #[test]
    fn xy_stage_writes_both_axes_and_leaves_the_others() {
        let m = mouse(131);
        {
            let mut m = m.lock().unwrap();
            m.block[O_POLLING] = 0x84;
            m.block[O_DISABLED] = 0b1111_1100;
            m.block[O_STAGES] = 0x12;
            m.block[13..17].copy_from_slice(&[3, 5, 7, 9]);
        }
        let before = m.lock().unwrap().block.clone();
        let mut d = open(&m);
        let (cx, st) = testkit::ctx();
        d.read_all(&cx);
        let mut new = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!((new.dpi_count, new.dpi[0], new.dpi[1]), (2, 400, 800));
        new.dpi[1] = 1200;
        new.active_stage = 2;
        d.apply_settings(&cx, new).unwrap();
        let after = m.lock().unwrap().block.clone();
        assert_eq!(changed(&before, &after), vec![O_STAGES, O_DPI + 2, O_DPI + 3]);
        assert_eq!(after[O_STAGES..=O_DPI + 3], [0x22, 0b1111_1100, 3, 5, 11, 11]);
    }

    #[test]
    fn a_stored_dpi_below_the_limit_does_not_block_other_changes() {
        let m = mouse(167);
        m.lock().unwrap().block[13] = 0; // 100 DPI
        let mut d = open(&m);
        let (cx, st) = testkit::ctx();
        d.read_all(&cx);
        let mut new = st.lock().unwrap().settings.clone().unwrap();
        new.rate_idx = 1;
        d.apply_settings(&cx, new.clone()).unwrap();
        assert_eq!(m.lock().unwrap().block[13], 0);
        new.dpi[1] = 300;
        assert!(d.apply_settings(&cx, new).is_err());
        assert_eq!(writes(&m).len(), 1);
    }

    #[test]
    fn a_shorter_answer_is_never_written_back() {
        let m = mouse(167);
        let mut d = open(&m);
        let (cx, st) = testkit::ctx();
        d.read_all(&cx);
        let mut new = st.lock().unwrap().settings.clone().unwrap();
        new.dpi[0] = 1000;
        m.lock().unwrap().block.truncate(140);
        assert!(d.apply_settings(&cx, new).is_err());
        assert!(writes(&m).is_empty());
    }

    #[test]
    fn a_write_the_mouse_does_not_keep_is_rolled_back() {
        let m = mouse(167);
        m.lock().unwrap().deaf = vec![O_POLLING];
        let mut d = open(&m);
        let (cx, st) = testkit::ctx();
        d.read_all(&cx);
        let mut new = st.lock().unwrap().settings.clone().unwrap();
        new.rate_idx = 1;
        new.dpi[0] = 600;
        assert!(d.apply_settings(&cx, new).is_err());
        assert_eq!(m.lock().unwrap().block, block(167));
        assert_eq!(writes(&m).len(), 2);
        assert_eq!(st.lock().unwrap().settings.as_ref().unwrap().dpi[0], 400);
    }

    #[test]
    fn debounce_is_read_back_and_rolled_back() {
        let m = mouse(167);
        let mut d = open(&m);
        let (cx, st) = testkit::ctx();
        d.read_all(&cx);
        let mut new = st.lock().unwrap().settings.clone().unwrap();
        new.debounce_ms = 12;
        d.apply_settings(&cx, new.clone()).unwrap();
        assert_eq!(m.lock().unwrap().debounce, 12);
        assert!(writes(&m).is_empty());

        // refused by the mouse: the block change of the same apply goes back too
        m.lock().unwrap().keep_debounce = true;
        new.debounce_ms = 4;
        new.rate_idx = 1;
        assert!(d.apply_settings(&cx, new).is_err());
        assert_eq!(m.lock().unwrap().block, block(167));
    }

    #[test]
    fn unreadable_debounce_is_not_offered() {
        let m = mouse(167);
        m.lock().unwrap().stall_short = true;
        let mut d = open(&m);
        let (cx, st) = testkit::ctx();
        d.read_all(&cx);
        assert_eq!((d.caps().debounce_max, d.caps().debounce_opts.len()), (0, 0));
        let mut new = st.lock().unwrap().settings.clone().unwrap();
        new.debounce_ms = 8;
        assert!(d.apply_settings(&cx, new).is_err());
        assert!(m.lock().unwrap().sent.iter().all(|s| s.1[..2] != [CMD_DEBOUNCE, 4]));
    }

    #[test]
    fn unknown_sensor_is_read_only() {
        let m = mouse(167);
        m.lock().unwrap().block[O_SENSOR] = 0x42;
        let mut d = open(&m);
        let (cx, st) = testkit::ctx();
        d.read_all(&cx);
        assert!(!d.caps().settings && d.caps().onboard.lighting.is_none());
        let new = st.lock().unwrap().settings.clone().unwrap();
        assert!(d.apply_settings(&cx, new).is_err());
        assert!(writes(&m).is_empty());
    }

    #[test]
    fn light_changes_only_the_chosen_effect() {
        let m = mouse(167);
        let mut d = open(&m);
        let (cx, st) = testkit::ctx();
        d.read_all(&cx);
        let cur = st.lock().unwrap().light.clone().unwrap();
        d.apply_light(&cx, &cur).unwrap();
        assert!(writes(&m).is_empty());

        // breathing single with a colour: effect, its parameters and its colour (stored red, blue, green)
        let mut new = cur.clone();
        new.effect = Some(FX_BREATH);
        new.colors = vec![Some("#102030".into())];
        d.apply_light(&cx, &new).unwrap();
        let after = m.lock().unwrap().block.clone();
        assert_eq!(changed(&block(167), &after), vec![O_EFFECT, O_BREATH_COLOR, O_BREATH_COLOR + 1, O_BREATH_COLOR + 2]);
        assert_eq!(after[O_BREATH_COLOR..O_BREATH_COLOR + 3], [0x10, 0x30, 0x20]);
        // brightness 2 was what the window showed: the effect's own byte already had it
        assert_eq!(after[O_BREATH], 0x23);
        let shown = st.lock().unwrap().light.clone().unwrap();
        assert_eq!((shown.effect, shown.brightness, shown.speed), (Some(FX_BREATH), Some(2), Some(3)));

        // a colour on an effect without one is refused
        let mut new = shown.clone();
        new.effect = Some(FX_WAVE);
        new.colors = vec![Some("#ffffff".into())];
        assert!(d.apply_light(&cx, &new).is_err());
        assert_eq!(writes(&m).len(), 1);
    }

    #[test]
    fn short_blocks_have_no_wave_and_no_led_mice_no_light() {
        let mut b = block(123);
        assert!(edit_light(&mut b, &Light { colors: vec![None], effect: Some(FX_WAVE), brightness: None, speed: None }).is_err());
        b[O_EFFECT] = FX_NONE;
        assert!(light_of(&b).is_none());
        assert!(edit_light(&mut b, &Light { colors: vec![None], effect: Some(FX_OFF), brightness: None, speed: None }).is_err());
    }

    #[test]
    fn a_padded_answer_is_read_but_never_written() {
        let m = mouse(520);
        let mut d = open(&m);
        let (cx, st) = testkit::ctx();
        d.read_all(&cx);
        let mut new = st.lock().unwrap().settings.clone().unwrap();
        new.rate_idx = 1;
        assert!(d.apply_settings(&cx, new).is_err());
        assert!(writes(&m).is_empty());
    }

    #[test]
    fn whitelist() {
        assert!(allowed(5, &[0x11, 0, 0, 0, 0]));
        assert!(allowed(5, &[0x1A, 8, 0, 0, 0]));
        // firmware, other profiles, an out-of-range debounce, a command with other bytes
        for c in [[0x01, 0, 0, 0, 0], [0x21, 0, 0, 0, 0], [0x31, 0, 0, 0, 0], [0x1A, 9, 0, 0, 0], [0x11, 0, 1, 0, 0]] {
            assert!(!allowed(5, &c), "{c:02X?}");
        }
        let mut data = block(167)[1..].to_vec();
        data[2] = 159;
        assert!(allowed(4, &data) && allowed(6, &data));
        assert!(!allowed(3, &data));
        data[2] = 0;
        assert!(!allowed(4, &data));
    }
}
