//! Dell mice through the Dell Secure Link USB receiver (VID 413C, PID 2119).
//!
//! Every frame comes from Dell's own software, read statically (never installed, run or connected): Dell Display and
//! Peripheral Manager 2.4.0.17 (`DDPM-Setup_2.4.0.17.exe` from dell.com, InstallShield → `Setup-x64-DPeM-Core.exe`,
//! NSIS) and its native plugins `com.dell.DPM.Plugin.PhysicalDevice.Dongle.dll` (all receiver frames) and
//! `com.dell.DPM.Plugin.LogicalDevice.MS900.dll` (what the MS900 asks for). The receiver PID comes from Dell's MS900
//! Firmware Update Utility (`FWUpdaterApp_V0071.exe`, dell.com): `vid_413c&pid_2119` with type USB (the RF dongle),
//! `vid_413c&pid_211b` with type BLE (the MS900 itself over Bluetooth). Details: docs/dell-protocol.md.
//!
//! Wire format (Dongle.dll 0x180007C10 / 0x1800075F0): feature report ID 0x08 on the receiver's vendor collection
//! (usage page 0xFF01, usage 1), 32 bytes `08 cmd args..` zero-padded. Every command is a SET_FEATURE of that frame and
//! then a GET_FEATURE of report 0x08 whose reply starts `08 cmd`.
//!
//! - `Model::Ms900`: an MS900 paired to the receiver. Battery (0x10), DPI read (0x14, setting 0x8D), DPI write (0x13,
//!   setting 0x0D, u16 LE) only on a receiver of generation >= 3 (DDPM's own condition for that path).
//!   It connects only to an MS900 that passes all three of DDPM's conditions (name "MS900", capability bit 0x02,
//!   generation >= 3), so its DPI controls are never shown for a mouse it cannot set.
//! - `Model::Receiver`: any other Dell mouse paired to the same receiver (DDPM picks a plugin by the paired name), and an
//!   MS900 short of those conditions. Battery only: the 0x10 read lives in the receiver plugin and is the same for every
//!   paired mouse. Every 30 s (on the worker's reads) it checks whether an MS900 the MS900 model can set is there now
//!   and then lets go of the receiver.
//!
//! Never sent: pairing control (0x04), unpair (0x06), DPI level (0x11), any other setting type (report rate 0x10,
//! backlight 0x12, granular DPI 0x7A, scroll 0x7B, macro keys), firmware/bootloader, Smart Pointer. The one other
//! frame is DDPM's button takeover for back / forward (`08 FF 01 mask slot`, see `pc.rs`): those buttons then do an
//! action on the PC, and are given back when the driver lets go or, by a guard process, when Wispmouse ends. DDPM's MS900 plugin reads and writes no mouse setting besides the DPI value; report rate, DPI slots and
//! scroll inversion exist only in its plugins for other mice. The DPI the MS900 takes (min, max,
//! step) is read from the mouse; nothing outside it is written.

use std::sync::atomic::{AtomicI8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, DpiRange, Driver, Limits};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Button, Firmware, Settings, DEFAULT_SETTINGS};

pub mod pc;
pub use pc::guard_main;

pub const VID: u16 = 0x413C;
/// Dell Secure Link USB receiver (MS900 FW updater: `vid_413c&pid_2119`, nType USB).
pub const PID_RECEIVER: u16 = 0x2119;
/// MS900 over Bluetooth LE (MS900 FW updater: `vid_413c&pid_211b`, nType BLE). Not opened yet: Windows names BLE HID
/// paths `vid&02413c_pid&211b`, which `hid::find_*` does not match. See docs/dell-protocol.md.
#[cfg_attr(not(test), allow(dead_code))]
pub const PID_MS900_BLE: u16 = 0x211B;
const USAGE_PAGE: u16 = 0xFF01;
const USAGE: u16 = 0x0001;
/// The receiver collection whose input report 1 carries its events (MI_02, seen on the user's receiver 2026-12-15).
const EVENT_PAGE: u16 = 0xFF00;
/// Least time between two takeovers sent again because the mouse woke (`01 06`).
const RETAKE_EVERY: Duration = Duration::from_secs(10);
/// Report ID and length DDPM uses on the receiver (`mov byte [rax], 8`, `fill(0, 0x20)`).
pub const REPORT_ID: u8 = 0x08;
pub const REPORT_LEN: usize = 32;
const MODE_DONGLE: &str = "2.4 GHz";

pub const CMD_VERSION: u8 = 0x01;
pub const CMD_PAIRED_INFO: u8 = 0x03;
pub const CMD_EXT_CAPS: u8 = 0x0C;
pub const CMD_BATTERY: u8 = 0x10;
pub const CMD_SET_SETTING: u8 = 0x13;
pub const CMD_GET_SETTING: u8 = 0x14;
/// Setting type: DPI value (u16 LE). With 0x80 set it is the read of that setting (`or sil, 0x80`, `mov r9b, 0x8D`).
pub const SETTING_DPI: u8 = 0x0D;
pub const READ_FLAG: u8 = 0x80;
/// DDPM asks paired slots 1..=6 (`inc esi; cmp esi, 6; jle`).
pub const SLOTS: u8 = 6;
/// Paired device type 2 = mouse (DDPM accepts 1 and 2; the MS900 updater names 1 KEYBOARD, 2 MOUSE).
pub const TYPE_MOUSE: u8 = 2;
/// Paired capability bit DDPM checks before it reads the DPI (`test byte [rbx+0x3C], 2`).
#[cfg_attr(not(test), allow(dead_code))]
pub const CAP_DPI_VALUE: u8 = 0x02;
/// Highest DPI the whitelist lets through at all; the real bound is what the mouse reports.
const DPI_CEILING: u16 = 32000;

/// Time the receiver gets to fetch an uncached setting from the mouse before we read again.
const FETCH_WAIT: Duration = Duration::from_millis(300);
/// Read-back after a DPI write: the receiver caches the value once the mouse confirms it.
const CONFIRM_WAIT: Duration = Duration::from_millis(1500);
const CONFIRM_POLL: Duration = Duration::from_millis(150);
const REFRESH_EVERY: Duration = Duration::from_secs(30);
/// A receiver with nothing this model takes (e.g. only a Dell keyboard on it) is scanned again after this long, not on
/// every 3 s connect round (each scan is 8 SET/GET pairs).
const SCAN_BACKOFF: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Model {
    Ms900,
    Receiver,
}

const fn caps(id: &'static str, name: &'static str, models: &'static [&'static str], settings: bool) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings,
        // wide bounds for the window only: the MS900 reports its own min / max / step, every write is checked against
        // that read (State.limits.dpi_ranges carries it to the window)
        dpi_min: if settings { 1 } else { 0 },
        dpi_max: if settings { DPI_CEILING } else { 0 },
        dpi_step: 1,
        rates_hz: &[],
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: if settings { 1 } else { 0 },
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras: &[],
        reset: false,
        onboard: super::NO_ONBOARD,
        official_app: Some("Dell Peripheral Manager"),
        official_msg: "App resmi mouse sedang terbuka",
        // DDPM's service process (Setup-x64-DPeM-Core.exe, OriginalFilename DPMService.exe) owns the receiver
        official_exe: Some("DPMService.exe"),
        usb_ids: &[(VID, PID_RECEIVER)],
    }
}

pub static CAPS_MS900: Caps = Caps {
    // back / forward do a PC action while Wispmouse runs (pc.rs); nothing is stored in the mouse
    buttons: true,
    onboard: pc::ONBOARD,
    ..caps("dell-ms900", "Dell MS900", &["Dell Pro Premium Mouse MS900 (receiver USB)"], true)
};
pub static CAPS_RECEIVER: Caps = caps(
    "dell-receiver",
    "Dell Secure Link",
    &["Mouse Dell lain di receiver Secure Link (baterai saja)"],
    false,
);

// ---------- frames ----------

/// `08 cmd args..` (DDPM 0x180007C10: report ID 8, command, up to 30 data bytes; the rest of the 32 bytes is zero).
pub fn frame(cmd: u8, args: &[u8]) -> Vec<u8> {
    let mut f = vec![REPORT_ID, cmd];
    f.extend_from_slice(&args[..args.len().min(REPORT_LEN - 2)]);
    f
}

pub fn version_req() -> Vec<u8> {
    frame(CMD_VERSION, &[])
}

pub fn ext_caps_req() -> Vec<u8> {
    frame(CMD_EXT_CAPS, &[])
}

pub fn paired_info_req(slot: u8) -> Vec<u8> {
    frame(CMD_PAIRED_INFO, &[slot])
}

pub fn battery_req(slot: u8) -> Vec<u8> {
    frame(CMD_BATTERY, &[slot])
}

/// getSetting (0x1800074D0): `08 14 slot type`.
pub fn dpi_read_req(slot: u8) -> Vec<u8> {
    frame(CMD_GET_SETTING, &[slot, SETTING_DPI | READ_FLAG])
}

/// setSetting with the read flag and no data (0x180017870 when the receiver has no cached value): `08 13 slot 8D 00`.
pub fn dpi_fetch_req(slot: u8) -> Vec<u8> {
    frame(CMD_SET_SETTING, &[slot, SETTING_DPI | READ_FLAG, 0])
}

/// setSetting (0x180007260) for the DPI value as the MS900 sends it (0x180015FF0, generation >= 3):
/// `08 13 slot 0D 02 lo hi`.
pub fn dpi_write_req(slot: u8, dpi: u16) -> Vec<u8> {
    let [lo, hi] = dpi.to_le_bytes();
    frame(CMD_SET_SETTING, &[slot, SETTING_DPI, 2, lo, hi])
}

/// The only frames this driver may send (checked right before every write). `f` includes the report ID.
pub fn allowed(model: Model, f: &[u8]) -> bool {
    if f.len() < 2 || f.len() > REPORT_LEN || f[0] != REPORT_ID {
        return false;
    }
    let slot_ok = |i: usize| f.get(i).is_some_and(|s| (1..=SLOTS).contains(s));
    match (f[1], f.len()) {
        (CMD_VERSION | CMD_EXT_CAPS, 2) => true,
        (CMD_PAIRED_INFO, 3) => slot_ok(2),
        (CMD_BATTERY, 3) => slot_ok(2),
        // button takeover (pc.rs): back / forward bits only; the MS900 model takes them, both models give them back
        (pc::CMD_INTERNAL, 5) => {
            f[2] == pc::SUB_TAKEOVER && slot_ok(4) && f[3] & !pc::MASK_ALLOWED == 0 && (f[3] == 0 || model == Model::Ms900)
        }
        (CMD_GET_SETTING, 4) => model == Model::Ms900 && slot_ok(2) && f[3] == SETTING_DPI | READ_FLAG,
        (CMD_SET_SETTING, 5) => model == Model::Ms900 && slot_ok(2) && f[3] == SETTING_DPI | READ_FLAG && f[4] == 0,
        (CMD_SET_SETTING, 7) => {
            let dpi = u16::from_le_bytes([f[5], f[6]]);
            model == Model::Ms900 && slot_ok(2) && f[3] == SETTING_DPI && f[4] == 2 && (1..=DPI_CEILING).contains(&dpi)
        }
        _ => false,
    }
}

// ---------- replies ----------

/// Charging guessed from the battery level, because the MS900 tells no charging state the hardware proves: on the
/// user's MS900 (2026-12-15) the state byte [4] stayed 0x7B with the cable in and out, plugging the cable made no USB
/// device and no input report, while the level rose 60 -> 63 % in a few minutes on the charger. So: a level 2 % above
/// the lowest one seen while not charging = charging; any drop, or no rise for `CHARGE_STALL` below 100 % = not.
#[derive(Default, Clone, Debug)]
pub struct ChargeGuess {
    charging: bool,
    /// Lowest level since charging last ended (not charging) or highest level and its time (charging).
    mark: Option<(u8, Instant)>,
    last: Option<u8>,
}

/// A level that has not risen for this long below 100 % means the cable is out.
pub const CHARGE_STALL: Duration = Duration::from_secs(10 * 60);

impl ChargeGuess {
    pub fn update(&mut self, p: u8, now: Instant) -> bool {
        let dropped = self.last.is_some_and(|l| p < l);
        self.last = Some(p);
        if self.charging {
            match self.mark {
                Some((hi, _)) if p > hi => self.mark = Some((p, now)),
                Some((_, at)) if dropped || (p < 100 && now.duration_since(at) >= CHARGE_STALL) => {
                    self.charging = false;
                    self.mark = Some((p, now));
                }
                None => self.mark = Some((p, now)),
                _ => {}
            }
        } else {
            match self.mark {
                Some((lo, _)) if p >= lo.saturating_add(2) || (p == 100 && p > lo) => {
                    self.charging = true;
                    self.mark = Some((p, now));
                }
                Some((lo, _)) if p < lo => self.mark = Some((p, now)),
                None => self.mark = Some((p, now)),
                _ => {}
            }
        }
        self.charging
    }
}

/// Paired mice among raw paired-info replies.
pub fn mice_of(raw: &[(u8, Result<Vec<u8>, String>)]) -> Vec<Paired> {
    raw.iter()
        .filter_map(|(s, r)| r.as_ref().ok().and_then(|r| parse_paired(*s, r)))
        .filter(|p| p.kind == TYPE_MOUSE)
        .collect()
}

/// Why the receiver is there but no Dell model took a mouse, shown in the window instead of a silent "not connected".
/// Lists what the receiver answered (first bytes in hex), so a real receiver tells what differs from DDPM's layout.
pub fn scan_note(generation: &Result<Option<i8>, String>, raw: &[(u8, Result<Vec<u8>, String>)]) -> String {
    let hex = |r: &[u8]| r.iter().take(16).map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ");
    let gen = match generation {
        Ok(Some(g)) => format!("generasi {g}"),
        Ok(None) => "generasi tidak ada".into(),
        Err(e) => format!("versi tidak terbaca ({e})"),
    };
    let answered: Vec<String> = raw.iter().filter_map(|(s, r)| r.as_ref().ok().map(|r| format!("slot {s}: {}", hex(r)))).collect();
    let slots = if answered.is_empty() {
        let first = raw.first().and_then(|(_, r)| r.as_ref().err()).cloned().unwrap_or_default();
        format!("tidak ada slot yang menjawab ({first})")
    } else {
        answered.join("; ")
    };
    format!("Receiver Dell ditemukan, tapi mouse yang dipasangkan tidak terbaca. {gen}; {slots}")
}

/// The reply DDPM accepts for `cmd`: `08 cmd ..` (0x1800075F0 compares bytes 0 and 1).
pub fn answers(cmd: u8, r: &[u8]) -> bool {
    r.len() >= 2 && r[0] == REPORT_ID && r[1] == cmd
}

/// Receiver generation from 0x01 + 0x0C (0x1800059A0): 0x0C exists when byte 0x1F of the 0x01 reply is not zero, and
/// its byte 5 is the generation. None = no extended capability (an older receiver).
pub fn parse_generation(version: &[u8], ext: Option<&[u8]>) -> Option<i8> {
    if !answers(CMD_VERSION, version) || version.get(0x1F).copied().unwrap_or(0) == 0 {
        return None;
    }
    let e = ext?;
    (answers(CMD_EXT_CAPS, e) && e.len() > 5).then(|| e[5] as i8)
}

pub fn needs_ext_caps(version: &[u8]) -> bool {
    answers(CMD_VERSION, version) && version.get(0x1F).copied().unwrap_or(0) != 0
}

/// One paired device (0x180005FF0): slot echo at 2, type at 3, capability at 4, name from byte 8 (NUL-terminated).
#[derive(Clone, Debug, PartialEq)]
pub struct Paired {
    pub slot: u8,
    pub kind: u8,
    pub capability: u8,
    pub name: String,
}

pub fn parse_paired(slot: u8, r: &[u8]) -> Option<Paired> {
    // Real Secure Link receiver (2026-12-15, user's MS900 on slot 1):
    // `08 03 01 01 02 EF 91 31 4D 53 39 30 30 00..` = slot echo, 01, type 2 (mouse) at [4], name at [8]. The static
    // reading of DDPM put the type at [3]; the hardware has it at [4], so [3] is kept raw and not used as a gate.
    if !answers(CMD_PAIRED_INFO, r) || r.len() < 9 || r[2] != slot || !(1..=2).contains(&r[4]) {
        return None;
    }
    // the name ends at its NUL; byte 0x11 is a separate field in DDPM's layout, so it never runs past that
    let end = r[8..0x11.min(r.len())].iter().position(|&b| b == 0).map_or(0x11.min(r.len()), |p| 8 + p);
    let name: String = r[8..end].iter().filter(|b| b.is_ascii_graphic() || **b == b' ').map(|&b| b as char).collect();
    Some(Paired { slot, kind: r[4], capability: r[3], name: name.trim().to_string() })
}

/// The MS900 model takes a paired device only when DDPM itself would set its DPI: a mouse named "MS900" with the DPI
/// capability bit, on a receiver of generation >= 3. Anything short of that is the Receiver model's (battery only), so
/// the window never shows DPI controls for a mouse whose DPI the driver refuses.
pub fn ms900_ready(p: &Paired, generation: Option<i8>) -> bool {
    // no capability-bit gate: its byte is not where the static reading put it (see parse_paired); the DPI read must
    // still answer before any setting shows or a write is planned
    p.kind == TYPE_MOUSE && p.name == "MS900" && generation.is_some_and(|g| g >= 3)
}

/// The paired mouse `model` talks to (first by slot). The two models never pick the same device.
pub fn pick(model: Model, mice: &[Paired], generation: Option<i8>) -> Option<Paired> {
    mice.iter()
        .filter(|p| p.kind == TYPE_MOUSE)
        .find(|p| ms900_ready(p, generation) == (model == Model::Ms900))
        .cloned()
}

/// Battery reply (0x1800067B0): `08 10 slot level state`; level < 0 = unknown, above 100 = 100 (as DDPM clamps).
/// The state byte ("chargingStatusAndState") is not decoded: DDPM's meaning of its values is not proven yet.
pub fn parse_battery(slot: u8, r: &[u8]) -> Option<Battery> {
    if !answers(CMD_BATTERY, r) || r.len() < 5 || r[2] != slot {
        return None;
    }
    let level = r[3] as i8;
    Some(Battery { percent: (level >= 0).then(|| (level as u8).min(100)), charging: false, ..Battery::now() })
}

/// DPI data (0x1800162B0 + the MS900's "dpiData" log): u16 LE value / min / max / step at bytes 5, 7, 9, 11.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DpiData {
    pub dpi: u16,
    pub min: u16,
    pub max: u16,
    pub step: u16,
}

impl DpiData {
    pub fn takes(&self, v: u16) -> bool {
        v >= self.min && v <= self.max && (v - self.min) % self.step == 0
    }

    pub fn range(&self) -> DpiRange {
        DpiRange { min: self.min, max: self.max, step: self.step }
    }
}

/// Ok(None) = the receiver has no cached value yet (DDPM: byte 3 or 4 is zero, then it asks the mouse).
pub fn parse_dpi(r: &[u8]) -> Result<Option<DpiData>, String> {
    if !answers(CMD_GET_SETTING, r) || r.len() < 13 {
        return Err("balasan DPI tidak dikenal".into());
    }
    if r[3] == 0 || r[4] == 0 {
        return Ok(None);
    }
    let w = |i: usize| u16::from_le_bytes([r[i], r[i + 1]]);
    let d = DpiData { dpi: w(5), min: w(7), max: w(9), step: w(11) };
    if d.step == 0 || d.min == 0 || d.min > d.max || d.max > DPI_CEILING || !d.takes(d.dpi) {
        return Err(format!("data DPI tidak masuk akal: {d:?}"));
    }
    Ok(Some(d))
}

/// The shared Settings model for one DPI value (the MS900 has no stages Wispmouse can show, no polling control).
pub fn settings_of(d: &DpiData) -> Settings {
    Settings { rate_idx: 1, dpi_count: 1, active_stage: 1, dpi: crate::protocol::stages([d.dpi, 0, 0, 0, 0, 0]), debounce_ms: 0, ..DEFAULT_SETTINGS }
}

/// The DPI write `new` needs, after the caps check, against what the mouse said it takes. None = nothing to write.
pub fn plan(d: &DpiData, cur: &Settings, new: &Settings) -> Result<Option<u16>, String> {
    check_settings(&CAPS_MS900, d.max, new, cur)?;
    if new.scroll_reversed != cur.scroll_reversed {
        return Err("Mouse ini belum mendukung balik arah scroll di Wispmouse.".into());
    }
    let v = new.dpi[0];
    if v == d.dpi {
        return Ok(None);
    }
    if !d.takes(v) {
        return Err(format!("DPI {v} tidak didukung mouse ini ({}..{} kelipatan {})", d.min, d.max, d.step));
    }
    Ok(Some(v))
}

/// The event for a re-read that found DPI `d` where State showed `old`: the MS900 has one DPI value, so a new value
/// the mouse got without us is its DPI button (events not heard here), shown as a DPI-button event for stage 1.
fn reread_event(old: Option<&Settings>, d: &DpiData) -> Event {
    match old {
        Some(o) if o.dpi[0] != 0 && o.dpi[0] != d.dpi => Event::DpiButton(1),
        _ => Event::Changed,
    }
}

/// Outcome of a DPI write: the read-back decides, also when the write's own reply was lost (the SET may still have
/// reached the receiver, so State must show what the mouse has, not what it had before).
pub fn confirmed(v: u16, write: Result<(), String>, read_back: &DpiData) -> Result<(), String> {
    if read_back.dpi == v {
        return Ok(());
    }
    match write {
        // error 31: the receiver holds the setting for a sleeping mouse and refuses new ones for a few seconds
        Err(e) if e.contains("kode 31") => Err("Mouse Dell tidak menjawab (mungkin sedang tidur). Gerakkan mouse lalu coba lagi.".into()),
        Err(e) => Err(format!("tulis DPI gagal: {e}")),
        Ok(()) => Err("Mouse belum mengonfirmasi DPI baru. Gerakkan mouse lalu coba lagi.".into()),
    }
}

// ---------- driver ----------

pub struct Dell {
    model: Model,
    dev: Option<hid::Device>,
    /// Paired slot of the mouse we talk to.
    slot: u8,
    generation: Option<i8>,
    name: String,
    next_refresh: Instant,
    /// Set when the last scan found nothing for this model: no new scan before it (cleared when the receiver is gone).
    idle_until: Option<Instant>,
    /// Charging as seen from the level (the receiver has no charging flag the hardware proves).
    charge: ChargeGuess,
    /// MS900 back / forward choices (pc.rs), shared with the listener thread.
    table: Arc<Mutex<[Button; 8]>>,
    /// Takeover mask sent since connect (None = nothing yet).
    sent: Option<u8>,
    listener: Option<pc::Listener>,
    /// DPI +/- pressed on a taken button, done here (this thread owns the receiver handle).
    dpi_steps: Arc<AtomicI8>,
    next_retake: Instant,
}

impl Dell {
    pub fn new(model: Model) -> Self {
        Dell {
            model,
            dev: None,
            slot: 0,
            generation: None,
            name: String::new(),
            next_refresh: Instant::now(),
            idle_until: None,
            charge: ChargeGuess::default(),
            table: Arc::new(Mutex::new(pc::STOCK)),
            sent: None,
            listener: None,
            dpi_steps: Arc::new(AtomicI8::new(0)),
            next_retake: Instant::now(),
        }
    }

    fn table(&self) -> [Button; 8] {
        *self.table.lock().unwrap()
    }

    fn marker() -> Option<std::path::PathBuf> {
        super::CONFIG_DIR.get().map(|d| pc::marker(d))
    }

    /// One whitelisted SET without a reply (the takeover: DDPM reads none). Tried again while the receiver refuses SETs
    /// because the mouse sleeps (Windows error 31).
    fn send(&mut self, f: &[u8], tries: u32) -> Result<(), String> {
        if !allowed(self.model, f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist Dell"));
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut last = String::new();
        for i in 0..tries.max(1) {
            if i > 0 {
                sleep(Duration::from_millis(400));
            }
            match dev.set_feature(REPORT_ID, &f[1..]) {
                Ok(()) => return Ok(()),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    fn start_listener(&mut self) -> Result<(), String> {
        if self.listener.as_ref().is_some_and(|l| !l.done.load(Ordering::Relaxed)) {
            return Ok(());
        }
        self.listener = None;
        let path = hid::find_collection(VID, PID_RECEIVER, Some(2), EVENT_PAGE, None)
            .ok_or("koleksi event receiver Dell (MI_02, 0xFF00) tidak ada")?;
        self.listener = Some(pc::Listener::spawn(&path, self.slot, self.table.clone(), self.dpi_steps.clone())?);
        Ok(())
    }

    /// Makes the receiver's takeover match the button table: back / forward with a PC action are taken, the rest given
    /// back. The listener, the marker and the guard come first, so the buttons come back however this run ends. A
    /// takeover left by an earlier run (it and its guard both ended first) is given back or taken again here.
    fn sync_takeover(&mut self, tries: u32) -> Result<(), String> {
        if self.dev.is_none() || self.slot == 0 {
            return Ok(());
        }
        let me = std::process::id();
        let marker = Self::marker();
        let stale = marker.as_deref().and_then(pc::read_marker).filter(|&(_, pid)| pid != me);
        if let Some((s, _)) = stale.filter(|&(s, _)| s != self.slot) {
            self.send(&pc::takeover_req(0, s), tries)?;
        }
        let want = if self.model == Model::Ms900 { pc::mask_of(&self.table()) } else { 0 };
        let Some(mask) = pc::next_mask(want, self.sent, stale.map(|(s, _)| s)) else { return Ok(()) };
        if mask != 0 {
            let m = marker.as_deref().ok_or("folder config tidak ada")?;
            self.start_listener()?;
            pc::write_marker(m, self.slot, me)?;
            if let Err(e) = pc::ensure_guard(m) {
                pc::remove_marker(m, me);
                return Err(e);
            }
        }
        self.send(&pc::takeover_req(mask, self.slot), tries)?;
        self.sent = Some(mask);
        if mask == 0 {
            self.listener = None;
            if let Some(m) = marker.as_deref() {
                pc::remove_marker(m, me);
                if let Some((_, pid)) = stale {
                    pc::remove_marker(m, pid);
                }
            }
        }
        Ok(())
    }

    /// Gives taken buttons back (driver lets go: official app opened, mouse gone, app closing).
    fn give_back(&mut self) {
        if self.sent.is_some_and(|m| m != 0) && self.send(&pc::takeover_req(0, self.slot), 3).is_ok() {
            if let Some(m) = Self::marker() {
                pc::remove_marker(&m, std::process::id());
            }
        }
        self.sent = None;
        self.listener = None; // its thread lets every pressed key go
    }

    fn caps_of(model: Model) -> &'static Caps {
        match model {
            Model::Ms900 => &CAPS_MS900,
            Model::Receiver => &CAPS_RECEIVER,
        }
    }

    /// The receiver's vendor collection that carries the 32-byte feature report (DPMService picks usage page 0xFF01,
    /// usage 1, feature report ID 8). Lists and queries only.
    fn find_path() -> Option<String> {
        hid::find_named(VID, PID_RECEIVER, USAGE_PAGE, Some(USAGE))
            .into_iter()
            .map(|(p, _)| p)
            .find(|p| hid::collection(p).is_some_and(|c| c.feature_len as usize == REPORT_LEN))
    }

    /// One whitelisted command: SET_FEATURE of `f`, then GET_FEATURE of report 8 until it answers `f[1]`.
    fn xfer(&mut self, f: &[u8], tries: u32) -> Result<Vec<u8>, String> {
        if !allowed(self.model, f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist Dell"));
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut last = String::from("receiver tidak menjawab");
        for _ in 0..tries.max(1) {
            dev.set_feature(REPORT_ID, &f[1..])?;
            match dev.get_feature(REPORT_ID) {
                Ok(r) if answers(f[1], &r) => return Ok(r),
                Ok(r) => last = format!("balasan tidak cocok: {:02X?}", &r[..r.len().min(6)]),
                Err(e) => last = e,
            }
            sleep(Duration::from_millis(50));
        }
        Err(last)
    }

    /// Generation of the receiver (None when it has no extended capability).
    fn read_generation(&mut self) -> Result<Option<i8>, String> {
        let v = self.xfer(&version_req(), 2)?;
        let e = if needs_ext_caps(&v) { Some(self.xfer(&ext_caps_req(), 2)?) } else { None };
        Ok(parse_generation(&v, e.as_deref()))
    }

    /// Raw paired-info replies of slots 1..=6 (an empty slot simply does not answer with its slot number).
    fn paired_raw(&mut self) -> Vec<(u8, Result<Vec<u8>, String>)> {
        (1..=SLOTS).map(|s| (s, self.xfer(&paired_info_req(s), 1))).collect()
    }

    /// Paired mice of the receiver.
    fn paired_mice(&mut self) -> Vec<Paired> {
        mice_of(&self.paired_raw())
    }

    /// Receiver model only: an MS900 the MS900 model would take is on the receiver now (its generation or paired info
    /// was not read at connect, or it was paired later). Then the Receiver model lets go so the MS900 model connects.
    fn ms900_waiting(&mut self) -> bool {
        if self.model != Model::Receiver || self.dev.is_none() {
            return false;
        }
        let Ok(generation) = self.read_generation() else { return false };
        let mice = self.paired_mice();
        pick(Model::Ms900, &mice, generation).is_some()
    }

    fn can_set_dpi(&self) -> bool {
        self.model == Model::Ms900 && self.generation.is_some_and(|g| g >= 3)
    }

    /// DPI data of the MS900. When the receiver has no cached value it asks the mouse once (DDPM's own fallback) and
    /// reads again.
    fn read_dpi(&mut self) -> Result<DpiData, String> {
        if !self.can_set_dpi() {
            return Err("receiver ini belum didukung untuk DPI (generasi < 3)".into());
        }
        let slot = self.slot;
        if let Some(d) = parse_dpi(&self.xfer(&dpi_read_req(slot), 2)?)? {
            return Ok(d);
        }
        self.xfer(&dpi_fetch_req(slot), 1)?;
        for _ in 0..3 {
            sleep(FETCH_WAIT);
            if let Some(d) = parse_dpi(&self.xfer(&dpi_read_req(slot), 1)?)? {
                return Ok(d);
            }
        }
        Err("mouse belum mengirim nilai DPI ke receiver".into())
    }

    /// Puts the DPI data in State. `awake` = the mouse is known to answer (a read, or a write it confirmed): only then
    /// is it marked responding and the error cleared. `ev` is the event to raise.
    fn put_dpi_with(&self, cx: &Ctx, d: &DpiData, awake: bool, ev: Event) {
        let set = settings_of(d);
        let limits = Some(Limits { dpi_ranges: Some(vec![d.range()]), ..Default::default() });
        let max = d.max;
        cx.update_event(
            |s| {
                if s.settings.as_ref() != Some(&set) {
                    s.settings = Some(set);
                }
                if s.limits != limits {
                    s.limits = limits;
                }
                if let Some(fw) = s.firmware.as_mut() {
                    fw.max_dpi = max;
                }
                if awake {
                    s.responding = true;
                    s.error = None;
                }
            },
            ev,
        );
    }

    fn put_dpi(&self, cx: &Ctx, d: &DpiData) {
        self.put_dpi_with(cx, d, true, Event::Changed);
    }

    fn reread(&mut self, cx: &Ctx) -> Option<Settings> {
        if self.dev.is_none() || !self.can_set_dpi() {
            return None;
        }
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let d = self.read_dpi().ok()?;
        // a DPI the mouse got without us (its DPI button, events not heard here) is a DPI-button event
        let ev = reread_event(cx.state().settings.as_ref(), &d);
        self.put_dpi_with(cx, &d, true, ev);
        Some(settings_of(&d))
    }
}

impl Driver for Dell {
    fn caps(&self) -> &'static Caps {
        Self::caps_of(self.model)
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        if !hid::present(VID, PID_RECEIVER) {
            self.idle_until = None;
            return Connect::Absent;
        }
        if self.idle_until.is_some_and(|t| Instant::now() < t) {
            return Connect::Absent;
        }
        let Some(path) = Self::find_path() else {
            if self.model == Model::Receiver {
                cx.update(|s| s.error = Some("Receiver Dell ditemukan, tapi koleksi HID 0xFF01 (feature 32 byte) tidak ada".into()));
            }
            return Connect::Absent;
        };
        match hid::Device::open_shared(&path) {
            Ok(d) => self.dev = Some(d),
            Err(e) => {
                cx.update(|s| s.error = Some(format!("gagal membuka receiver Dell: {e}")));
                return Connect::Failed;
            }
        }
        if self.dev.as_ref().is_some_and(|d| d.caps.feature_len as usize != REPORT_LEN) {
            self.release();
            return Connect::Absent;
        }
        let generation = self.read_generation();
        self.generation = generation.clone().unwrap_or(None);
        let raw = self.paired_raw();
        let mice = mice_of(&raw);
        // MS900 model: only an MS900 whose DPI DDPM would set (name, capability bit 1, generation >= 3); every other
        // paired mouse, an MS900 short of that included, is the Receiver model's (battery only)
        let Some(p) = pick(self.model, &mice, self.generation) else {
            // nothing of ours is paired: let the other Dell model / drivers look, and do not scan again every round.
            // The Receiver model is tried last and takes every mouse the MS900 model leaves, so when it finds none
            // either, no Dell mouse was read: say why instead of a silent "not connected".
            if self.model == Model::Receiver {
                let note = scan_note(&generation, &raw);
                cx.update(|s| s.error = Some(note));
            }
            self.release();
            self.idle_until = Some(Instant::now() + SCAN_BACKOFF);
            return Connect::Absent;
        };
        self.idle_until = None;
        self.slot = p.slot;
        self.name = p.name.clone();
        let gen_txt = self.generation.map_or("-".to_string(), |g| g.to_string());
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let name = format!("Dell {}", p.name);
        if self.model == Model::Ms900 {
            if let Some(dir) = super::CONFIG_DIR.get() {
                *self.table.lock().unwrap() = pc::load_buttons(dir);
            }
        }
        let buttons = (self.model == Model::Ms900).then(|| self.table());
        let takeover = self.sync_takeover(3).err().map(|e| format!("Tombol Back/Forward belum bisa diambil alih: {e}"));
        cx.update(|s| {
            s.limits = None;
            s.battery_none = false;
            s.connected = true;
            if buttons.is_some() {
                s.buttons = buttons;
            }
            s.responding = false;
            s.cable = false;
            s.mode = Some(MODE_DONGLE.into());
            s.error = takeover.clone();
            s.firmware = Some(Firmware {
                name: name.clone(),
                receiver: format!("Secure Link (generasi {gen_txt})"),
                mouse: String::new(),
                model: name,
                max_dpi: 0,
            });
        });
        Connect::Ok
    }

    fn forget_waits(&mut self) {
        self.idle_until = None;
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.give_back();
        self.dev = None;
        self.slot = 0;
    }

    fn plug_changed(&mut self) -> bool {
        self.dev.is_some() != hid::present(VID, PID_RECEIVER)
    }

    fn read_all(&mut self, cx: &Ctx) {
        // the Receiver model has no settings, so the worker calls this on every battery tick: now and then check that
        // it is not holding the receiver while an MS900 the MS900 model can set is there (reconnect picks that model)
        if self.model == Model::Receiver && Instant::now() >= self.next_refresh {
            self.next_refresh = Instant::now() + REFRESH_EVERY;
            if self.ms900_waiting() {
                self.release();
                return;
            }
        }
        let bat = self.read_battery(cx);
        let dpi = if self.can_set_dpi() { Some(self.read_dpi()) } else { None };
        if let Some(Ok(d)) = &dpi {
            self.put_dpi(cx, d);
        }
        cx.update(|s| {
            if bat.is_some() {
                s.battery = bat.clone();
            }
            match &dpi {
                Some(Ok(_)) => {}
                Some(Err(e)) => {
                    s.responding = bat.is_some();
                    s.error = Some(format!("baca DPI gagal: {e}"));
                }
                None => {
                    s.responding = bat.is_some();
                    if bat.is_some() {
                        s.error = None;
                    }
                }
            }
        });
    }

    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if self.dev.is_none() || self.slot == 0 {
            return None;
        }
        let slot = self.slot;
        let r = self.xfer(&battery_req(slot), 1).ok()?;
        let mut b = parse_battery(slot, &r)?;
        if let Some(p) = b.percent {
            b.charging = self.charge.update(p, Instant::now());
        } else {
            // no level now: keep the last known one rather than none (alerts and the tray number stay right)
            let mut last = cx.state().battery.unwrap_or_else(Battery::now);
            last.percent = self.charge.last;
            b = b.keep(Some(&last));
            b.charging = self.charge.charging;
        }
        Some(b)
    }

    /// The DPI button on the mouse is not heard (its events come on another collection we do not open): read again now
    /// and then.
    fn refresh_model(&mut self, cx: &Ctx) {
        if Instant::now() >= self.next_refresh {
            self.reread(cx);
        }
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        if self.dev.is_none() || !self.can_set_dpi() {
            return Ok(None);
        }
        self.reread(cx).map(Some).ok_or_else(|| "Mouse tidak menjawab; tidak ada yang ditulis".into())
    }

    /// Taken buttons: the listener thread runs their actions; here the takeover is sent again when the mouse woke or the
    /// listener stopped, and DPI +/- presses are written.
    fn pump(&mut self, cx: &Ctx) {
        if self.model != Model::Ms900 || self.dev.is_none() {
            return;
        }
        let mut again = false;
        if let Some(l) = &self.listener {
            again = l.status.swap(false, Ordering::Relaxed) || l.done.load(Ordering::Relaxed);
        }
        // a taken button whose takeover was not confirmed (refused while the mouse slept) counts too
        again |= self.sent != Some(pc::mask_of(&self.table()));
        if again && Instant::now() >= self.next_retake {
            self.next_retake = Instant::now() + RETAKE_EVERY;
            self.sent = self.sent.filter(|&m| m == 0);
            let _ = self.sync_takeover(1);
        }
        let step = self.dpi_steps.swap(0, Ordering::Relaxed);
        if step != 0 && self.can_set_dpi() {
            if let Ok(d) = self.read_dpi() {
                let v = (d.dpi as i32 + step as i32 * d.step as i32).clamp(d.min as i32, d.max as i32) as u16;
                if v != d.dpi {
                    let mut new = settings_of(&d);
                    new.dpi[0] = v;
                    let _ = self.apply_settings(cx, new);
                }
            }
        }
    }

    /// Back / forward of the MS900: saved on the PC (the mouse stores nothing), then the takeover follows.
    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        if self.model != Model::Ms900 {
            return Err("Mouse ini belum mendukung atur tombol.".into());
        }
        let dir = super::CONFIG_DIR.get().cloned().ok_or("folder config tidak ada")?;
        let old = self.table();
        pc::check_buttons(&old, &new)?;
        if new != old {
            pc::save_buttons(&dir, &new)?;
            *self.table.lock().unwrap() = new;
            if let Err(e) = self.sync_takeover(3) {
                // the receiver kept what it had: so do the table and the file
                *self.table.lock().unwrap() = old;
                let _ = pc::save_buttons(&dir, &old);
                cx.update(|s| s.buttons = Some(old));
                return Err(format!("Tombol belum bisa diatur: {e}. Gerakkan mouse lalu coba lagi."));
            }
        }
        cx.update(|s| s.buttons = Some(new));
        Ok(())
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        if !self.can_set_dpi() {
            return Err("Mouse Dell ini belum mendukung atur DPI di Wispmouse.".into());
        }
        // read first, in this same apply
        let d = self.read_dpi().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = settings_of(&d);
        let Some(v) = plan(&d, &cur, &new)? else {
            self.put_dpi(cx, &d);
            return Ok(());
        };
        let slot = self.slot;
        // a lost reply does not prove the SET missed the receiver: read back either way, so State is what the mouse has
        let write = self.xfer(&dpi_write_req(slot, v), 1).map(|_| ());
        // Proven on the user's MS900 (docs/dell-protocol.md, "Hardware check"): the mouse applies the write within a few
        // ms (input report 01 0B .. 0D seq 01), but the receiver's cached 0x8D value stays the old one until it asks
        // the mouse again with `08 13 slot 8D 00`; then 01 0C brings the new value and the cache follows (~45 ms).
        // While the mouse sleeps, the receiver refuses further SETs for a few seconds (Windows error 31).
        sleep(CONFIRM_POLL);
        let _ = self.xfer(&dpi_fetch_req(slot), 2);
        let until = Instant::now() + CONFIRM_WAIT;
        let mut last = d;
        while Instant::now() < until {
            sleep(CONFIRM_POLL);
            if let Ok(Some(a)) = self.xfer(&dpi_read_req(slot), 1).and_then(|r| parse_dpi(&r)) {
                last = a;
                if a.dpi == v {
                    break;
                }
            }
        }
        self.next_refresh = Instant::now() + REFRESH_EVERY;
        let result = confirmed(v, write, &last);
        // the cached value is shown either way; "responding" only when the mouse confirmed the write (after an error 31
        // the receiver refused it because the mouse sleeps, and its cache proves nothing about the mouse)
        self.put_dpi_with(cx, &last, result.is_ok(), Event::Changed);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// After a cable or receiver came or went, nothing keeps the next connect from asking (`Driver::forget_waits`).
    #[test]
    fn forget_waits_clears_them() {
        let mut d = Dell::new(Model::Receiver);
        d.idle_until = Some(Instant::now() + SCAN_BACKOFF);
        d.forget_waits();
        assert!(d.idle_until.is_none());
    }

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    fn padded(f: &[u8]) -> Vec<u8> {
        let mut v = f.to_vec();
        v.resize(REPORT_LEN, 0);
        v
    }

    /// Read-only probe of the real receiver: only 08 01, 08 0C and 08 03 1..6 (the frames connect() sends).
    /// Run by hand: `cargo test dell_probe -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn dell_probe() {
        let mut d = Dell::new(Model::Receiver);
        let path = Dell::find_path().expect("no 413C:2119 collection FF01/1 with 32-byte feature report");
        println!("path {path}");
        d.dev = Some(hid::Device::open_shared(&path).expect("open"));
        println!("feature_len {}", d.dev.as_ref().unwrap().caps.feature_len);
        for f in [version_req(), ext_caps_req()] {
            println!("{} -> {:?}", hex(&f), d.xfer(&f, 2).map(|r| hex(&r)));
        }
        let raw = d.paired_raw();
        for (s, r) in &raw {
            println!("slot {s} -> {:?}", r.as_ref().map(|r| hex(r)));
        }
        println!("mice {:?}", mice_of(&raw));
        d.release();
    }

    /// Read-only probe of the MS900 on slot 1: only 08 10 01 (battery) and 08 14 01 8D (DPI getSetting).
    /// Run by hand: `cargo test dell_probe_ms900 -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn dell_probe_ms900() {
        let mut d = Dell::new(Model::Ms900);
        let path = Dell::find_path().expect("no receiver collection");
        d.dev = Some(hid::Device::open_shared(&path).expect("open"));
        for f in [battery_req(1), dpi_read_req(1)] {
            let r = d.xfer(&f, 2);
            println!("{} -> {:?}", hex(&f), r.as_ref().map(|r| hex(r)));
            if let Ok(r) = r {
                match f[1] {
                    CMD_BATTERY => println!("  battery {:?}", parse_battery(1, &r)),
                    _ => println!("  dpi {:?}", parse_dpi(&r)),
                }
            }
        }
        d.release();
    }

    /// DPI write test on the MS900 (user approved): read, write 1800, poll the read-back, restore the old value.
    /// Run by hand: `cargo test dell_probe_write -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn dell_probe_write() {
        let mut d = Dell::new(Model::Ms900);
        d.generation = Some(3);
        d.slot = 1;
        let path = Dell::find_path().expect("no receiver collection");
        d.dev = Some(hid::Device::open_shared(&path).expect("open"));
        let old = d.read_dpi().expect("read");
        println!("before {old:?}");
        let target = if old.dpi == 1800 { 1600 } else { 1800 };
        assert!(old.takes(target));
        for (v, label) in [(target, "write"), (old.dpi, "restore")] {
            let f = dpi_write_req(1, v);
            let w = d.xfer(&f, 1);
            println!("{label} {} -> {:?}", hex(&f), w.as_ref().map(|r| hex(r)));
            let t = Instant::now();
            loop {
                let r = d.read_dpi();
                let ok = r.as_ref().is_ok_and(|r| r.dpi == v);
                if ok || t.elapsed() > CONFIRM_WAIT {
                    println!("  read-back after {:?}: {:?}", t.elapsed(), r);
                    break;
                }
                sleep(CONFIRM_POLL);
            }
        }
        println!("after {:?}", d.read_dpi());
        d.release();
    }

    /// Like dell_probe_write, but also listens to the receiver's input reports (01 0B = setting confirmed, 01 0C =
    /// setting changed) and asks the mouse (08 13 01 8D 00) before the read-back. Restores the old DPI.
    /// Run by hand: `cargo test dell_probe_events -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn dell_probe_events() {
        let mut d = Dell::new(Model::Ms900);
        d.generation = Some(3);
        d.slot = 1;
        d.dev = Some(hid::Device::open_shared(&Dell::find_path().unwrap()).unwrap());
        // every vendor collection of the receiver that has input reports
        let mut evs: Vec<(String, hid::Device)> = [(Some(2), 0xFF00), (Some(3), 0xFF02)]
            .into_iter()
            .filter_map(|(mi, page)| hid::find_collection(VID, PID_RECEIVER, mi, page, None))
            .filter_map(|p| hid::Device::open_shared(&p).ok().map(|d| (p, d)))
            .collect();
        for (p, _) in &evs {
            println!("events {p}");
        }
        let mut buf = [0u8; 600];
        let mut listen = |ms: u64| {
            let t = Instant::now();
            while t.elapsed() < Duration::from_millis(ms) {
                for (i, (_, ev)) in evs.iter_mut().enumerate() {
                    if let Ok(n) = ev.read_timeout(&mut buf, 30) {
                        if n > 0 {
                            println!("    event[{i}] {:?}: {}", t.elapsed(), hex(&buf[..n.min(16)]));
                        }
                    }
                }
            }
        };
        listen(300);
        let old = d.read_dpi().unwrap();
        println!("before {old:?}");
        let target = if old.dpi == 1800 { 1600 } else { 1800 };
        for v in [target, old.dpi] {
            let f = dpi_write_req(1, v);
            let t = Instant::now();
            let mut w = d.xfer(&f, 1);
            while w.is_err() && t.elapsed() < Duration::from_secs(10) {
                listen(500);
                w = d.xfer(&f, 1);
            }
            println!("write {} after {:?} -> {:?}", hex(&f), t.elapsed(), w.map(|r| hex(&r[..6])));
            listen(800);
            let fetch = dpi_fetch_req(1);
            let t = Instant::now();
            let mut r = d.xfer(&fetch, 1);
            while r.is_err() && t.elapsed() < Duration::from_secs(10) {
                listen(500);
                r = d.xfer(&fetch, 1);
            }
            println!("  fetch {} after {:?} -> {:?}", hex(&fetch), t.elapsed(), r.map(|r| hex(&r[..6])));
            for _ in 0..3 {
                listen(1000);
                println!("  cached {:?}", d.read_dpi().map(|r| r.dpi));
            }
        }
        d.release();
    }

    /// Restore the MS900 DPI to 1600 (the value read before the write tests), retrying while the receiver refuses.
    /// Run by hand: `cargo test dell_restore_1600 -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn dell_restore_1600() {
        let mut d = Dell::new(Model::Ms900);
        d.slot = 1;
        d.dev = Some(hid::Device::open_shared(&Dell::find_path().unwrap()).unwrap());
        let f = dpi_write_req(1, 1600);
        for i in 0..10 {
            let r = d.xfer(&f, 1);
            println!("try {i}: {} -> {:?}", hex(&f), r.as_ref().map(|r| hex(&r[..6])));
            if r.is_ok() {
                break;
            }
            sleep(Duration::from_millis(1000));
        }
        println!("read {:?}", d.xfer(&dpi_read_req(1), 2).map(|r| hex(&r[..13])));
    }

    /// Charging study (read-only): for 120 s, every 2 s read `08 10 01` and the 413C USB ids present, and print every
    /// input report of the receiver's vendor collections. The user plugs / unplugs the MS900 cable meanwhile.
    /// Run by hand: `cargo test dell_probe_charging -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn dell_probe_charging() {
        let mut d = Dell::new(Model::Receiver);
        d.dev = Some(hid::Device::open_shared(&Dell::find_path().unwrap()).unwrap());
        let mut evs: Vec<hid::Device> = [(Some(2), 0xFF00), (Some(3), 0xFF02)]
            .into_iter()
            .filter_map(|(mi, page)| hid::find_collection(VID, PID_RECEIVER, mi, page, None))
            .filter_map(|p| hid::Device::open_shared(&p).ok())
            .collect();
        let mut buf = [0u8; 600];
        let start = Instant::now();
        let mut last_ids = Vec::new();
        let mut last_bat = String::new();
        while start.elapsed() < Duration::from_secs(90) {
            let ids: Vec<String> = hid::present_ids()
                .into_iter()
                .filter(|(v, _)| *v == VID)
                .map(|(v, p)| format!("{v:04X}:{p:04X}"))
                .collect();
            if ids != last_ids {
                println!("{:>6.1}s usb {ids:?}", start.elapsed().as_secs_f32());
                last_ids = ids;
            }
            let bat = d.xfer(&battery_req(1), 1).map(|r| hex(&r[..12])).unwrap_or_else(|e| e);
            if bat != last_bat {
                println!("{:>6.1}s bat {bat}", start.elapsed().as_secs_f32());
                last_bat = bat;
            }
            let t = Instant::now();
            while t.elapsed() < Duration::from_secs(2) {
                for (i, ev) in evs.iter_mut().enumerate() {
                    if let Ok(n) = ev.read_timeout(&mut buf, 30) {
                        if n > 0 && buf[1] != 0x07 {
                            println!("{:>6.1}s ev[{i}] {}", start.elapsed().as_secs_f32(), hex(&buf[..n.min(16)]));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn charging_from_the_level() {
        let t0 = Instant::now();
        let m = |s: u64| t0 + Duration::from_secs(s * 60);
        let mut g = ChargeGuess::default();
        assert!(!g.update(60, m(0)));
        assert!(!g.update(61, m(1)), "one step up is not enough (gauge jitter)");
        assert!(g.update(62, m(2)), "the user's MS900 on the charger: 60 -> 62");
        assert!(g.update(63, m(3)));
        assert!(g.update(63, m(9)), "a slow minute is still charging");
        assert!(!g.update(62, m(10)), "a drop ends it");
        assert!(!g.update(61, m(20)));
        // full on the charger stays charging; a stall below 100 % ends it
        let mut f = ChargeGuess::default();
        f.update(97, m(0));
        assert!(f.update(99, m(2)));
        assert!(f.update(100, m(3)));
        assert!(f.update(100, m(60)), "100 % on the cable: charging (full)");
        let mut s = ChargeGuess::default();
        s.update(50, m(0));
        assert!(s.update(52, m(2)));
        assert!(!s.update(52, m(13)), "no rise for 10 min below 100 %");
    }

    #[test]
    fn scan_note_shows_replies() {
        let raw = vec![(1, Ok(vec![0x08, 0x03, 0x01, 0x02, 0x03])), (2, Err("get feature: timeout".to_string()))];
        let n = scan_note(&Ok(Some(3)), &raw);
        assert!(n.contains("generasi 3") && n.contains("slot 1: 08 03 01 02 03") && !n.contains("slot 2"));
        let none = vec![(1, Err("receiver tidak menjawab".to_string()))];
        assert!(scan_note(&Err("x".into()), &none).contains("tidak ada slot yang menjawab (receiver tidak menjawab)"));
        assert!(mice_of(&raw).is_empty()); // r.len() < 9: not a paired mouse
    }

    /// Frames byte for byte as DDPM's receiver plugin builds them (0x180007C10: `08 cmd data..`, 32 bytes; setSetting
    /// 0x180007260: slot, type, length, data; MS900 DPI write 0x180015FF0: type 0x0D, u16 LE).
    #[test]
    fn frames_match_ddpm() {
        assert_eq!(hex(&version_req()), "08 01");
        assert_eq!(hex(&ext_caps_req()), "08 0C");
        assert_eq!(hex(&paired_info_req(1)), "08 03 01");
        assert_eq!(hex(&battery_req(2)), "08 10 02");
        assert_eq!(hex(&dpi_read_req(1)), "08 14 01 8D");
        assert_eq!(hex(&dpi_fetch_req(1)), "08 13 01 8D 00");
        assert_eq!(hex(&dpi_write_req(1, 1600)), "08 13 01 0D 02 40 06");
        assert_eq!(hex(&dpi_write_req(3, 4000)), "08 13 03 0D 02 A0 0F");
        // set_feature pads to the 32-byte report like QByteArray::fill(0, 0x20)
        assert_eq!(padded(&dpi_write_req(1, 1600)).len(), REPORT_LEN);
    }

    #[test]
    fn whitelist() {
        for m in [Model::Ms900, Model::Receiver] {
            for f in [version_req(), ext_caps_req(), paired_info_req(1), paired_info_req(6), battery_req(1)] {
                assert!(allowed(m, &f), "{m:?} {}", hex(&f));
            }
            // pairing control, unpair, DPI level (old receivers), anything unknown
            for cmd in [0x00u8, 0x02, 0x04, 0x05, 0x06, 0x08, 0x0B, 0x0D, 0x0E, 0x11, 0x12, 0xFF] {
                assert!(!allowed(m, &frame(cmd, &[1])), "{m:?} {cmd:02X}");
                assert!(!allowed(m, &frame(cmd, &[1, 1])), "{m:?} {cmd:02X}");
            }
            // button takeover as DDPM sends it (0x180006990: 08 FF 01 mask slot): giving back by both models, taking back /
            // forward by the MS900 model only; Smart Pointer (0x80) and the other buttons never
            assert!(allowed(m, &pc::takeover_req(0, 1)) && allowed(m, &pc::takeover_req(0, 6)));
            assert_eq!(allowed(m, &pc::takeover_req(0x18, 1)), m == Model::Ms900);
            assert_eq!(allowed(m, &pc::takeover_req(0x08, 2)), m == Model::Ms900);
            for bad in [0x80u8, 0x01, 0x02, 0x04, 0x20, 0x40, 0x98, 0xFF] {
                assert!(!allowed(m, &pc::takeover_req(bad, 1)), "{m:?} mask {bad:02X}");
            }
            assert!(!allowed(m, &pc::takeover_req(0x08, 0)) && !allowed(m, &pc::takeover_req(0, 7)));
            assert!(!allowed(m, &[0x08, 0xFF, 0x02, 0x08, 0x01]) && !allowed(m, &[0x08, 0xFF, 0x01, 0x08, 0x01, 0x00]));
            // slot 0 / 7 do not exist
            assert!(!allowed(m, &battery_req(0)) && !allowed(m, &battery_req(7)) && !allowed(m, &paired_info_req(0)));
            // wrong report ID, oversize
            assert!(!allowed(m, &[0x12, CMD_BATTERY, 1]));
            assert!(!allowed(m, &[REPORT_ID; 33]));
        }
        // settings only for the MS900, only the DPI value, never report rate / backlight / granular DPI / scroll
        assert!(allowed(Model::Ms900, &dpi_read_req(1)) && !allowed(Model::Receiver, &dpi_read_req(1)));
        assert!(allowed(Model::Ms900, &dpi_fetch_req(1)) && !allowed(Model::Receiver, &dpi_fetch_req(1)));
        assert!(allowed(Model::Ms900, &dpi_write_req(1, 1600)) && !allowed(Model::Receiver, &dpi_write_req(1, 1600)));
        for t in [0x10u8, 0x12, 0x7A, 0x7B, 0x90, 0xFA, 0xFB] {
            assert!(!allowed(Model::Ms900, &frame(CMD_SET_SETTING, &[1, t, 2, 0x40, 0x06])), "type {t:02X}");
            assert!(!allowed(Model::Ms900, &frame(CMD_GET_SETTING, &[1, t])), "type {t:02X}");
        }
        assert!(!allowed(Model::Ms900, &dpi_write_req(1, 0)));
        assert!(!allowed(Model::Ms900, &dpi_write_req(1, DPI_CEILING + 1)));
        assert!(!allowed(Model::Ms900, &frame(CMD_SET_SETTING, &[1, SETTING_DPI, 3, 0x40, 0x06])), "length byte");
        assert!(!allowed(Model::Ms900, &frame(CMD_SET_SETTING, &[1, SETTING_DPI | READ_FLAG, 1])), "fetch with data");
    }

    #[test]
    fn replies() {
        // generation: 0x01 byte 0x1F set -> 0x0C byte 5
        let mut v = padded(&[REPORT_ID, CMD_VERSION, 2, 1, 4, 0]);
        assert!(parse_generation(&v, None).is_none());
        v[0x1F] = 1;
        assert!(needs_ext_caps(&v));
        let e = padded(&[REPORT_ID, CMD_EXT_CAPS, 0x55, 0, 1, 3]);
        assert_eq!(parse_generation(&v, Some(&e)), Some(3));
        assert_eq!(parse_generation(&v, Some(&padded(&[REPORT_ID, CMD_VERSION, 0, 0, 0, 3]))), None);
        // paired info as the user's real receiver answered (slot 1 = MS900, type 2 at [4], name from byte 8)
        let mut r = padded(&[REPORT_ID, CMD_PAIRED_INFO, 1, 1, 2, 0xEF, 0x91, 0x31]);
        r[8..13].copy_from_slice(b"MS900");
        r[0x1C] = 0x61;
        r[0x1E] = 0x37;
        assert_eq!(
            parse_paired(1, &r),
            Some(Paired { slot: 1, kind: 2, capability: 1, name: "MS900".into() })
        );
        assert_eq!(parse_paired(2, &r), None, "slot must echo");
        // an empty slot answers all zero after the command
        assert_eq!(parse_paired(2, &padded(&[REPORT_ID, CMD_PAIRED_INFO])), None, "empty slot");
        assert_eq!(mice_of(&[(1, Ok(r.clone()))]).len(), 1);
        // and the real receiver's 0x0C reply: generation 3 at [5]
        let real_ext = padded(&[REPORT_ID, CMD_EXT_CAPS, 7, 0, 2, 3, 1]);
        assert_eq!(parse_generation(&v, Some(&real_ext)), Some(3));
        assert!(ms900_ready(&parse_paired(1, &r).unwrap(), Some(3)));
        // the user's real MS900 (2026-12-15): battery 60 %, DPI 1600 in 800..8000 step 200
        let bat = padded(&[8, 0x10, 1, 0x3C, 0x78, 1, 0, 0, 0, 0xF4, 1]);
        assert_eq!(parse_battery(1, &bat).unwrap().percent, Some(60));
        let real = padded(&[8, 0x14, 1, 1, 0x8D, 0x40, 0x06, 0x20, 0x03, 0x40, 0x1F, 0xC8, 0x00]);
        assert_eq!(parse_dpi(&real).unwrap(), Some(DpiData { dpi: 1600, min: 800, max: 8000, step: 200 }));
        // battery: -1 unknown, clamp 100
        assert_eq!(parse_battery(1, &padded(&[8, 0x10, 1, 77, 0])).unwrap().percent, Some(77));
        assert_eq!(parse_battery(1, &padded(&[8, 0x10, 1, 0xFF, 0])).unwrap().percent, None);
        assert_eq!(parse_battery(1, &padded(&[8, 0x10, 1, 120, 0])).unwrap().percent, Some(100));
        assert_eq!(parse_battery(2, &padded(&[8, 0x10, 1, 50, 0])), None);
        assert_eq!(parse_battery(1, &padded(&[8, 0x12, 1, 50, 0])), None);
        // DPI: value / min / max / step at 5, 7, 9, 11
        let d = padded(&[8, 0x14, 1, 1, 0x0D, 0x40, 0x06, 0xE8, 0x03, 0x40, 0x1F, 0x64, 0x00]);
        assert_eq!(parse_dpi(&d).unwrap(), Some(DpiData { dpi: 1600, min: 1000, max: 8000, step: 100 }));
        assert_eq!(parse_dpi(&padded(&[8, 0x14, 1, 0, 0])).unwrap(), None, "not cached yet");
        assert!(parse_dpi(&padded(&[8, 0x14, 1, 1, 0x0D, 0x41, 0x06, 0xE8, 0x03, 0x40, 0x1F, 0x64, 0x00])).is_err());
        assert!(parse_dpi(&padded(&[8, 0x13, 1, 1, 0x0D])).is_err());
    }

    #[test]
    fn read_modify_write() {
        let d = DpiData { dpi: 1600, min: 1000, max: 8000, step: 100 };
        let cur = settings_of(&d);
        assert_eq!((cur.dpi_count, cur.active_stage, cur.dpi[0]), (1, 1, 1600));
        assert_eq!(plan(&d, &cur, &cur).unwrap(), None);
        let mut n = cur.clone();
        n.dpi[0] = 2400;
        assert_eq!(plan(&d, &cur, &n).unwrap(), Some(2400));
        n.dpi[0] = 2450;
        assert!(plan(&d, &cur, &n).is_err(), "off the mouse's step");
        n.dpi[0] = 8100;
        assert!(plan(&d, &cur, &n).is_err(), "above the mouse's max");
        n.dpi[0] = 900;
        assert!(plan(&d, &cur, &n).is_err(), "below the mouse's min");
        let mut s = cur.clone();
        s.scroll_reversed = true;
        assert!(plan(&d, &cur, &s).is_err());
        let mut c = cur.clone();
        c.dpi_count = 2;
        assert!(plan(&d, &cur, &c).is_err(), "stage count is fixed");
    }

    fn mouse(slot: u8, name: &str, capability: u8) -> Paired {
        Paired { slot, kind: TYPE_MOUSE, capability, name: name.into() }
    }

    /// The MS900 model connects only when every DDPM condition holds (else its DPI controls would show for a mouse
    /// whose settings never load); the Receiver model takes everything else and never the MS900 the other one takes.
    #[test]
    fn models_split_the_paired_mice() {
        let ms = mouse(2, "MS900", CAP_DPI_VALUE);
        let other = mouse(1, "MS5120W", 0);
        let kb = Paired { slot: 3, kind: 1, capability: 0xFF, name: "MS900".into() };
        let all = [other.clone(), ms.clone(), kb.clone()];
        assert_eq!(pick(Model::Ms900, &all, Some(3)), Some(ms.clone()));
        assert_eq!(pick(Model::Receiver, &all, Some(3)), Some(other.clone()));
        // only the MS900 paired: the Receiver model must not hide it
        assert_eq!(pick(Model::Receiver, &[ms.clone()], Some(3)), None);
        assert_eq!(pick(Model::Receiver, &[ms.clone()], Some(4)), None);
        // short of a condition: battery only through the Receiver model, never the MS900 model
        for (m, g) in [(ms.clone(), Some(2)), (ms.clone(), None), (mouse(2, "MS900 Pro", 0x01), Some(3))] {
            assert!(!ms900_ready(&m, g));
            assert_eq!(pick(Model::Ms900, &[m.clone()], g), None);
            assert_eq!(pick(Model::Receiver, &[m.clone()], g), Some(m));
        }
        // a keyboard (type 1) is never picked, whatever it is called
        assert_eq!(pick(Model::Ms900, &[kb.clone()], Some(3)), None);
        assert_eq!(pick(Model::Receiver, &[kb], Some(3)), None);
        // the slot of the picked mouse is the one every DPI frame goes to
        assert_eq!(pick(Model::Ms900, &all, Some(3)).unwrap().slot, 2);
    }

    /// The read-back decides a DPI write, also when the write's reply was lost.
    #[test]
    fn write_confirmed_by_read_back() {
        let at = |dpi| DpiData { dpi, min: 1000, max: 8000, step: 100 };
        assert!(confirmed(2400, Ok(()), &at(2400)).is_ok());
        assert!(confirmed(2400, Err("get feature: timeout".into()), &at(2400)).is_ok());
        assert!(confirmed(2400, Ok(()), &at(1600)).unwrap_err().contains("belum mengonfirmasi"));
        assert!(confirmed(2400, Err("set feature gagal (kode 31)".into()), &at(1600)).unwrap_err().contains("tidur"));
        assert!(confirmed(2400, Err("get feature: timeout".into()), &at(1600)).unwrap_err().contains("tulis DPI gagal"));
    }

    /// Audit B (dell 674->478): after a refused write (error 31, mouse asleep) the cached DPI is shown but the mouse is
    /// not marked responding and the error is not cleared; a confirmed write still marks it. Audit B (dell re-read):
    /// a new DPI found by the re-read is a DPI-button event.
    #[test]
    fn put_dpi_awake_and_reread_event() {
        use std::sync::{Arc, Mutex};
        let at = |dpi| DpiData { dpi, min: 1000, max: 8000, step: 100 };
        let shared = Arc::new(Mutex::new(crate::device::State { responding: false, error: Some("x".into()), ..Default::default() }));
        let events = Arc::new(Mutex::new(Vec::new()));
        let seen = events.clone();
        let cx = Ctx {
            shared: shared.clone(),
            on_event: Box::new(move |_, e| seen.lock().unwrap().push(matches!(e, Event::DpiButton(1)))),
        };
        let d = Dell::new(Model::Ms900);
        let failed = confirmed(2400, Err("set feature gagal (kode 31)".into()), &at(1600));
        d.put_dpi_with(&cx, &at(1600), failed.is_ok(), Event::Changed);
        {
            let s = shared.lock().unwrap();
            assert_eq!(s.settings.as_ref().unwrap().dpi[0], 1600, "cached value shown");
            assert!(!s.responding && s.error.is_some(), "not marked awake after error 31");
        }
        d.put_dpi_with(&cx, &at(2400), confirmed(2400, Ok(()), &at(2400)).is_ok(), Event::Changed);
        {
            let s = shared.lock().unwrap();
            assert!(s.responding && s.error.is_none());
        }
        // re-read events: only a changed, known DPI is a DPI-button event
        let st = settings_of(&at(1600));
        assert!(matches!(reread_event(Some(&st), &at(2400)), Event::DpiButton(1)));
        assert!(matches!(reread_event(Some(&st), &at(1600)), Event::Changed));
        assert!(matches!(reread_event(None, &at(2400)), Event::Changed));
        let mut unknown = st.clone();
        unknown.dpi[0] = 0;
        assert!(matches!(reread_event(Some(&unknown), &at(2400)), Event::Changed));
        assert_eq!(*events.lock().unwrap(), vec![false, false]);
    }

    #[test]
    fn caps_are_consistent() {
        assert_eq!(CAPS_MS900.usb_ids, &[(0x413C, 0x2119)]);
        assert_eq!(CAPS_RECEIVER.usb_ids, &[(0x413C, 0x2119)]);
        assert!(CAPS_MS900.settings && CAPS_MS900.battery && CAPS_MS900.max_stages == 1 && CAPS_MS900.rates_hz.is_empty());
        assert!(!CAPS_RECEIVER.settings && CAPS_RECEIVER.battery && CAPS_RECEIVER.max_stages == 0);
        for c in [&CAPS_MS900, &CAPS_RECEIVER] {
            assert!(!c.verified && !c.macros && !c.reset && !c.onboard_autoclick && c.extras.is_empty());
        }
        // back / forward on the PC: MS900 model only, and only those two slots
        assert!(CAPS_MS900.buttons && !CAPS_RECEIVER.buttons);
        assert_eq!(CAPS_MS900.onboard.remappable, &[3, 4]);
        assert!(CAPS_RECEIVER.onboard.remappable.is_empty());
        // the BLE id is documented but not claimed (its Windows path format is not matched yet)
        assert!(!CAPS_MS900.usb_ids.contains(&(VID, PID_MS900_BLE)));
    }
}
