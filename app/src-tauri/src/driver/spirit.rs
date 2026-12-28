//! Press Play Spirit (YJX chip): wired A8A4:2255 / dongle A8A5:2255, config collection MI_02 usage page FF01.
//! Frames and rules live in protocol.rs (pure, tested against device captures); this file does the I/O and the quirks:
//! cable + dongle at once, 0xFF placeholder replies, battery smoothing, the model read while the mouse sleeps.

use std::time::{Duration, Instant};

use super::{Caps, Connect, Ctx, Driver};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{self as p, Battery, Button, Firmware, Frame, Settings};

const REPLY_TIMEOUT: Duration = Duration::from_millis(1000);
const MODE_DONGLE: &str = "2.4 GHz";
pub const MODE_CABLE: &str = "Kabel USB";

const fn action(group: &'static str, label: &'static str, code: Button) -> super::ButtonAction {
    super::ButtonAction { group, label, code }
}

/// The Hub's button list (its Screenshot and My Computer are keyboard combinations, chosen there).
static ACTIONS: &[super::ButtonAction] = &[
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0x21, 0x55, 0, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
    action("Media", "Volume +", [0x30, 0xE9, 0, 0]),
    action("Media", "Volume −", [0x30, 0xEA, 0, 0]),
    action("Media", "Mute", [0x30, 0xE2, 0, 0]),
    action("Media", "Play / Pause", [0x30, 0xCD, 0, 0]),
    action("Khusus", "Polling rate +", [0xF0, 2, 1, 0]),
    action("Khusus", "Polling rate −", [0xF0, 2, 2, 0]),
    action("Khusus", "Ganti polling rate", [0xF0, 2, 3, 0]),
];

const SPIRIT_ONBOARD: super::Onboard = super::Onboard {
    remappable: &p::REMAP_SLOTS,
    button_actions: ACTIONS,
    profiles: p::PROFILES,
    profiles_buttons_only: true,
    wheel_limited: true,
    macro_slots: 9, // slot 10 is the onboard autoclicker
    macro_min_events: 1,
    macro_max_events: p::MACRO_MAX_EVENTS as u8,
    macro_max_delay: p::MACRO_DELAY_MAX,
    macro_modes: &[p::MACRO_MODE_COUNT, p::MACRO_MODE_HOLD, p::MACRO_MODE_TOGGLE],
    macro_max_count: 255,
    macro_whole_pool: true,
    ..super::NO_ONBOARD
};

pub static CAPS: Caps = Caps {
    id: "spirit",
    name: "Spirit",
    models: &["Spirit 3315", "Spirit 3311"],
    verified: true,
    settings: true,
    dpi_min: p::DPI_MIN,
    dpi_max: 12000,
    dpi_step: p::DPI_STEP,
    rates_hz: &p::RATES_HZ,
    debounce_max: p::DEBOUNCE_MAX,
    debounce_opts: &[],
    dpi_ranges: &[],
    max_stages: 6,
    scroll_reverse: true,
    buttons: true,
    macros: true,
    onboard_autoclick: true,
    battery: true,
    extras: &[],
    reset: true,
    onboard: SPIRIT_ONBOARD,
    official_app: Some("SPIRIT"),
    official_msg: "App SPIRIT resmi sedang terbuka",
    official_exe: Some("Press Play SPIRIT Gaming Mouse.exe"),
    usb_ids: &[(p::VID_WIRED, p::PID), (p::VID_DONGLE, p::PID)],
};

enum XErr {
    Io(String),
    NoReply,
}

#[derive(Default)]
pub struct Spirit {
    dev: Option<hid::Device>,
    /// The dongle, opened next to the cable for battery reads only.
    battery_dev: Option<hid::Device>,
    /// Last battery notification said "charging" (charging dock).
    dock_charging: bool,
    /// (dongle present, cable present) at the last scan.
    present: (bool, bool),
}

impl Spirit {
    /// Config-interface paths of (dongle, cable). Only this mouse's interfaces are opened (see hid.rs).
    /// NOVA Ergo v2 and ATLAS Lite use the same VID/PID and are left to their drivers (told apart by name).
    fn scan(&self) -> (Option<String>, Option<String>) {
        let mine = |vid| hid::find(vid, p::PID, p::CONFIG_MI, p::USAGE_PAGE).filter(|path| {
            yjx_family(vid, &hid::product_string(path).unwrap_or_default()) == "spirit"
        });
        (mine(p::VID_DONGLE), mine(p::VID_WIRED))
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.connected = false;
            s.responding = false;
            s.error = Some(why);
        });
    }

    /// Send one whitelisted frame and wait for `AA <cmd>`; notifications seen meanwhile are handled.
    fn xfer(&mut self, cx: &Ctx, req: &Frame) -> Result<Frame, XErr> {
        // refused before anything is written; returned early so the device is not dropped for it
        whitelisted(req).map_err(XErr::Io)?;
        let Some(dev) = self.dev.as_mut() else { return Err(XErr::Io("tidak terhubung".into())) };
        let (result, seen) = match exchange(dev, req) {
            Ok((f, seen)) => (Ok(f), seen),
            Err(e) => (Err(e), Vec::new()),
        };
        for r in seen {
            self.on_input(cx, &r);
        }
        match &result {
            Err(XErr::Io(e)) => self.drop_device(cx, format!("koneksi terputus: {e}")),
            // already quiet: skip the no-op event, so the 10 s probe of a sleeping mouse doesn't redraw the tray
            Err(XErr::NoReply) if cx.state().responding => cx.update(|s| s.responding = false),
            Err(XErr::NoReply) => {}
            Ok(_) => {}
        }
        result
    }

    fn on_input(&mut self, cx: &Ctx, r: &[u8]) {
        match p::parse_notify(r) {
            // a stage the mouse does not have (above its count, or above the 6 slots): no popup, nothing changed
            Some(p::Notify::DpiStage(stage)) if !stage_fits(stage, cx.state().settings.as_ref()) => {}
            Some(p::Notify::DpiStage(stage)) => cx.update_event(
                |s| {
                    if let Some(st) = s.settings.as_mut() {
                        st.active_stage = stage;
                    }
                    s.responding = true;
                },
                Event::DpiButton(stage),
            ),
            Some(p::Notify::Battery { percent, charging }) => {
                // the charging dock only shows up here: no USB device appears and 0x30 keeps its flag at 0
                self.dock_charging = charging;
                let st = cx.state();
                let raw = Battery { percent: Some(percent), charging, ..Battery::now() };
                let b = smooth_battery(raw, st.cable, false, st.battery.as_ref());
                cx.update(|s| {
                    s.battery = Some(b);
                    s.responding = true;
                });
            }
            None => {}
        }
    }

    /// The settings block and its values, with State's profile checked against the mouse's: when another program
    /// switched it, everything is read again and nothing is written.
    fn fresh_block(&mut self, cx: &Ctx) -> Result<(p::Block, Settings), String> {
        let r = self.ask(cx, &p::req_settings()).map_err(|e| Self::reply_err(e, "baca setting"))?;
        let (block, cur) = p::parse_settings(&r)?;
        let shown = cx.state().profile;
        if shown.is_some() && block.profile() != shown {
            self.read_all(cx);
            return Err(super::OTHER_PROFILE.into());
        }
        Ok((block, cur))
    }

    /// The mouse itself answers: a dongle whose mouse sleeps only gives placeholders, which are no settings.
    fn awake(&mut self, cx: &Ctx) -> Result<(), String> {
        let r = self.ask(cx, &p::req_settings()).map_err(|e| Self::reply_err(e, "baca setting"))?;
        p::parse_settings(&r)?;
        if !cx.state().responding {
            cx.update(|s| s.responding = true);
        }
        Ok(())
    }

    /// `xfer`, asked once more when no reply came: for reads, and for writes that may go out twice.
    fn ask(&mut self, cx: &Ctx, req: &Frame) -> Result<Frame, XErr> {
        match self.xfer(cx, req) {
            Err(XErr::NoReply) => self.xfer(cx, req),
            r => r,
        }
    }

    /// A write that is read back afterwards. Its echo sometimes gets lost over the dongle although the mouse took it
    /// (seen on device 2026-12-16; the Hub does not wait for one), so a missing echo leaves the verdict to the read-back.
    fn put(&mut self, cx: &Ctx, req: &Frame) -> Result<(), XErr> {
        match self.xfer(cx, req) {
            Err(XErr::NoReply) => {
                std::thread::sleep(Duration::from_millis(200));
                Ok(())
            }
            r => r.map(|_| ()),
        }
    }

    fn reply_err(e: XErr, what: &str) -> String {
        match e {
            XErr::NoReply => format!("{what}: mouse tidak merespon (sleep / jauh dari dongle?)"),
            XErr::Io(m) => format!("{what}: {m}"),
        }
    }
}

impl Driver for Spirit {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    /// With the cable plugged in, settings and writes go over the cable: the dongle then answers settings/button
    /// reads itself with 0xFF placeholders (seen on device). The dongle is kept open on the side for battery
    /// reads only, because over the cable the level sometimes reads a flat 100 % while charging.
    /// A path that is present but silent falls through to the next.
    fn connect(&mut self, cx: &Ctx) -> Connect {
        let (dongle, cable) = self.scan();
        self.present = (dongle.is_some(), cable.is_some());
        let has_cable = cable.is_some();
        self.battery_dev = None;
        let side_dongle = if has_cable { dongle.clone() } else { None };
        let order = if has_cable { [(cable, MODE_CABLE), (dongle, MODE_DONGLE)] } else { [(dongle, MODE_DONGLE), (cable, MODE_CABLE)] };
        let candidates: Vec<(String, &'static str)> = order.into_iter().filter_map(|(p, m)| p.map(|p| (p, m))).collect();
        if candidates.is_empty() {
            return Connect::Absent;
        }
        let n = candidates.len();
        let mut last_err = None;
        for (i, (path, mode)) in candidates.into_iter().enumerate() {
            let dev = match hid::Device::open(&path) {
                Ok(d) => d,
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            };
            self.dev = Some(dev);
            cx.update(|s| {
                s.connected = true;
                s.mode = Some(mode.into());
                s.cable = has_cable;
                s.error = None;
            });
            if i + 1 < n && self.xfer(cx, &p::req_firmware()).is_err() {
                self.dev = None;
                continue;
            }
            if mode == MODE_CABLE {
                self.battery_dev = side_dongle.and_then(|p| hid::Device::open(&p).ok());
            }
            return Connect::Ok;
        }
        if let Some(e) = last_err {
            cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
        }
        Connect::Failed
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.battery_dev = None;
        self.dock_charging = false;
    }

    fn plug_changed(&mut self) -> bool {
        let (d, w) = self.scan();
        (d.is_some(), w.is_some()) != self.present
    }

    fn read_all(&mut self, cx: &Ctx) {
        let fw = self.xfer(cx, &p::req_firmware()).ok().map(|r| p::parse_firmware(&r));
        let bat = self.read_battery(cx);
        let set = self.xfer(cx, &p::req_settings()).ok().and_then(|r| p::parse_settings(&r).ok());
        let (profile, set) = set.map_or((None, None), |(b, s)| (b.profile(), Some(s)));
        // not told which one is active: the last known, else the first, as before there were profiles
        let n = profile.or(cx.state().profile).unwrap_or(1);
        let btn = self.ask(cx, &p::req_buttons(n)).ok().and_then(|r| p::parse_buttons(n, &r).ok());
        let ok = set.is_some();
        cx.update(|s| {
            s.firmware = merge_firmware(s.firmware.take(), fw);
            if bat.is_some() {
                s.battery = bat;
            }
            if set.is_some() {
                s.settings = set;
                if s.profile != profile {
                    s.buttons = None; // the table of another profile must not be written into this one
                }
                s.profile = profile;
            }
            if btn.is_some() {
                s.buttons = btn;
            }
            s.responding = ok;
            s.error = if ok { None } else { Some("mouse tidak merespon (sleep / jauh dari dongle?)".into()) };
        });
    }

    /// Battery as shown to the user (see `smooth_battery`). With the cable in, the dongle's reading is preferred.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        if let Some(bd) = self.battery_dev.as_mut() {
            match exchange(bd, &p::req_battery()) {
                Ok((r, seen)) => {
                    for x in seen {
                        self.on_input(cx, &x);
                    }
                    let mut b = p::parse_battery(&r);
                    if b.percent.is_some() {
                        b.charging |= self.dock_charging;
                        let st = cx.state();
                        return Some(smooth_battery(b, st.cable, false, st.battery.as_ref()));
                    }
                }
                Err(_) => self.battery_dev = None,
            }
        }
        let r = self.xfer(cx, &p::req_battery()).ok()?;
        let st = cx.state();
        let mut b = p::parse_battery(&r);
        b.charging |= self.dock_charging;
        let via_cable = st.mode.as_deref() == Some(MODE_CABLE);
        Some(smooth_battery(b, st.cable, via_cable, st.battery.as_ref()))
    }

    /// Model read while the mouse was off: ask again now that it answers (read-only 0x03),
    /// so the name and the DPI limit (3315: 16000) become right.
    fn refresh_model(&mut self, cx: &Ctx) {
        if !cx.state().firmware.as_ref().is_some_and(|f| f.known()) {
            if let Some(fw) = self.xfer(cx, &p::req_firmware()).ok().map(|r| p::parse_firmware(&r)) {
                if fw.known() {
                    cx.update(|s| s.firmware = Some(fw));
                }
            }
        }
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut inputs = Vec::new();
        if let Some(dev) = self.dev.as_mut() {
            let mut buf = [0u8; 65];
            loop {
                match dev.read_timeout(&mut buf, 0) {
                    Ok(0) => break,
                    Ok(n) => inputs.push(strip(&buf[..n]).to_vec()),
                    Err(e) => {
                        self.drop_device(cx, format!("koneksi terputus: {e}"));
                        return;
                    }
                }
            }
        }
        // notifications that arrive on the side dongle (cable mode)
        if let Some(bd) = self.battery_dev.as_mut() {
            let mut buf = [0u8; 65];
            while let Ok(n) = bd.read_timeout(&mut buf, 0) {
                if n == 0 {
                    break;
                }
                inputs.push(strip(&buf[..n]).to_vec());
            }
        }
        for r in inputs {
            self.on_input(cx, &r);
        }
    }

    /// Official order: read block, 0x0F with patched block, then 0x22 / 0x23 when needed, then read back.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let (_, cur) = self.fresh_block(cx)?;
        cx.update(|s| s.settings = Some(cur.clone()));
        Ok(Some(cur))
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let max_dpi = cx.state().firmware.map(|f| f.max_dpi).unwrap_or(CAPS.dpi_max);
        let (mut block, cur) = self.fresh_block(cx)?;
        p::validate_settings(&new, &cur, max_dpi)?;
        block.apply(&new);
        if let Some(n) = block.profile() {
            block.set_profile(n); // stays on the active one
        }
        self.put(cx, &p::req_write_settings(&block)).map_err(|e| Self::reply_err(e, "tulis setting"))?;
        let st = new.active_stage as usize - 1;
        if new.active_stage != cur.active_stage || new.dpi[st] != cur.dpi[st] {
            self.ask(cx, &p::req_dpi_live(new.active_stage, new.dpi[st])).map_err(|e| Self::reply_err(e, "terapkan DPI"))?;
        }
        if new.rate_idx != cur.rate_idx {
            self.ask(cx, &p::req_rate(new.rate_idx)).map_err(|e| Self::reply_err(e, "terapkan polling"))?;
        }
        let r = self.ask(cx, &p::req_settings()).map_err(|e| Self::reply_err(e, "read-back"))?;
        let (_, after) = p::parse_settings(&r)?;
        cx.update(|s| {
            s.settings = Some(after.clone());
            s.responding = true;
            s.error = None;
        });
        if after != new {
            return Err("read-back tidak cocok dengan yang ditulis".into());
        }
        Ok(())
    }

    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        let n = self.fresh_block(cx)?.0.profile().unwrap_or(1);
        let r = self.ask(cx, &p::req_buttons(n)).map_err(|e| Self::reply_err(e, "baca tombol"))?;
        let cur = p::parse_buttons(n, &r)?;
        p::validate_buttons(&new, &cur)?;
        self.put(cx, &p::req_write_buttons(n, &new)).map_err(|e| Self::reply_err(e, "tulis tombol"))?;
        let r = self.ask(cx, &p::req_buttons(n)).map_err(|e| Self::reply_err(e, "read-back tombol"))?;
        let after = p::parse_buttons(n, &r)?;
        cx.update(|s| {
            s.buttons = Some(after);
            s.responding = true;
            s.error = None;
        });
        if after != new {
            return Err("read-back tombol tidak cocok".into());
        }
        Ok(())
    }

    /// As the Hub's `activateProfile`: the settings block as read, with bytes 3 and 4 = the profile, then 50 ms.
    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        if !(1..=p::PROFILES).contains(&n) {
            return Err("Mouse ini tidak punya profil onboard.".into());
        }
        let r = self.ask(cx, &p::req_settings()).map_err(|e| Self::reply_err(e, "baca setting"))?;
        let (mut block, _) = p::parse_settings(&r)?;
        block.set_profile(n);
        let sent = self.put(cx, &p::req_write_settings(&block)).map_err(|e| Self::reply_err(e, "ganti profil"));
        std::thread::sleep(Duration::from_millis(50));
        self.read_all(cx);
        sent?;
        match cx.state().profile {
            Some(p) if p == n => Ok(()),
            Some(p) => Err(format!("Mouse tetap di profil {p}.")),
            None => Err("Mouse tidak mengonfirmasi ganti profil.".into()),
        }
    }

    /// The Hub writes each chunk and waits 30 ms; then the commit frame. The official exe also waits for the mouse's
    /// answer and sends a frame again without one (`protocol::send_macro`). Over the cable every answer was seen to be a
    /// whole copy; over the dongle none was seen yet, so there an upload without such answers still counts, as long as
    /// the mouse is awake before and after it.
    fn upload_macro(&mut self, cx: &Ctx, slots: &[Option<Macro>], _keep: &[u8]) -> Result<(), String> {
        let slots: Vec<_> = slots.iter().map(|m| m.as_ref().map(|m| m.events.clone()).unwrap_or_default()).collect();
        let (pool, used) = p::build_macro_pool(&slots)?;
        let frames = p::req_macro_upload(&pool, used);
        if frames.iter().any(|f| !p::allowed(f)) {
            return Err("frame macro tidak valid".into());
        }
        self.awake(cx)?;
        let proven = cx.state().mode.as_deref() == Some(MODE_CABLE);
        p::send_macro(&frames, proven, |f, _| {
            let answered = match self.xfer(cx, f) {
                Ok(r) => p::macro_answered(f, &r),
                Err(XErr::NoReply) => false,
                Err(XErr::Io(e)) => return Err(format!("upload macro: {e}")),
            };
            std::thread::sleep(Duration::from_millis(30));
            Ok(answered)
        })?;
        self.awake(cx).map_err(|e| format!("macro mungkin belum tersimpan, simpan lagi: {e}"))
    }
}

/// Which Press Play driver owns an A8A4/A8A5:2255 interface, by its HID product name, with the official Hub's
/// rules (useDevices `match()`): "atlas" -> ATLAS Lite; "nova"/"saturn", or a dongle named "2.4G Wireless Mouse"
/// -> NOVA Ergo v2; anything else (our Spirit: "USB Receiver" / "SPIRIT") -> Spirit.
pub fn yjx_family(vid: u16, product: &str) -> &'static str {
    let n = product.to_lowercase();
    if super::ajazz_yjx::is_ajazz(product) {
        "ajazz-yjx"
    } else if n.contains("noir") {
        // Noir E1/S1 (driver::noir) and other Noir mice on these ids: never the Spirit driver
        "noir"
    } else if n.contains("atlas") {
        "atlas-lite"
    } else if n.contains("nova") || n.contains("saturn") || (vid == p::VID_DONGLE && n.contains("2.4g wireless mouse")) {
        "nova-ergo-v2"
    } else {
        "spirit"
    }
}

/// A DPI-stage notification for `stage` (1-based) names a stage the mouse has: at most its stage count when the
/// settings are known, and never above the 6 DPI slots of the settings block.
fn stage_fits(stage: u8, set: Option<&Settings>) -> bool {
    let count = set.map_or(6, |s| s.dpi_count.clamp(1, 6));
    (1..=count).contains(&stage)
}

pub fn smooth_battery(mut b: Battery, cable: bool, via_cable: bool, prev: Option<&Battery>) -> Battery {
    if cable {
        b.charging = true;
    }
    // over the cable the level sometimes reads a flat 100 % while charging (seen on device: cable 100 while the
    // dongle said 80); values below 100 over the cable matched the dongle. The flat 100 is not taken, but the last
    // known level stays (not None), so "full" / "unplug" still have a level to work with.
    if via_cable && b.percent == Some(100) {
        b = Battery { percent: None, ..b }.keep(prev);
    }
    // the level comes from the battery voltage, which wobbles a little: while discharging ignore small rises,
    // while charging ignore small drops
    let same_phase = prev.filter(|p| p.charging == b.charging).and_then(|p| p.percent);
    if let (Some(new), Some(old)) = (b.percent, same_phase) {
        let noise = if b.charging { new < old && old - new < 10 } else { new > old && new - old < 10 };
        if noise {
            b.percent = Some(old);
        }
    }
    b
}

/// Send one whitelisted frame on `dev` and wait for `AA <cmd>`. Returns the reply and the other input
/// reports seen meanwhile (stale ones drained first included), e.g. DPI-button notifications.
fn exchange(dev: &mut hid::Device, req: &Frame) -> Result<(Frame, Vec<Vec<u8>>), XErr> {
    whitelisted(req).map_err(XErr::Io)?;
    let mut buf = [0u8; 65];
    let mut seen = Vec::new();
    while let Ok(n) = dev.read_timeout(&mut buf, 0) {
        if n == 0 {
            break;
        }
        seen.push(strip(&buf[..n]).to_vec());
    }
    let mut out = [0u8; 65];
    out[1..].copy_from_slice(req);
    dev.write(&out).map_err(XErr::Io)?;
    let deadline = Instant::now() + REPLY_TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now()).as_millis() as i32;
        if left <= 0 {
            return Err(XErr::NoReply);
        }
        let n = dev.read_timeout(&mut buf, left).map_err(XErr::Io)?;
        if n == 0 {
            return Err(XErr::NoReply);
        }
        let r = strip(&buf[..n]);
        if p::is_reply(r, req[1]) {
            let mut f = [0u8; 64];
            f.copy_from_slice(&r[..64]);
            return Ok((f, seen));
        }
        seen.push(r.to_vec());
    }
}

/// Checked before every write: an error, not a panic, so a bad frame cannot kill the HID worker thread.
fn whitelisted(req: &Frame) -> Result<(), String> {
    if p::allowed(req) {
        Ok(())
    } else {
        Err(format!("frame di luar whitelist {:02x}/{:02x}", req[1], req[2]))
    }
}

/// Windows input reports start with the report ID (0 here); strip it.
fn strip(r: &[u8]) -> &[u8] {
    if r.len() == 65 && r[0] == 0 {
        &r[1..]
    } else {
        r
    }
}

/// A firmware reply without the mouse version (dongle answering alone while the mouse sleeps) must not
/// overwrite a known model: it would drop the 3315's DPI limit to 12000.
fn merge_firmware(old: Option<Firmware>, new: Option<Firmware>) -> Option<Firmware> {
    match (old, new) {
        (Some(o), Some(n)) if o.known() && !n.known() => Some(o),
        (o, None) => o,
        (_, n) => n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bat(p: Option<u8>, c: bool) -> Battery {
        Battery { percent: p, charging: c, ..Battery::now() }
    }

    #[test]
    fn family_by_name() {
        // the user's Spirit (docs/raw/phase1-*-enumerate.txt) stays with this driver
        assert_eq!(yjx_family(p::VID_DONGLE, "USB Receiver"), "spirit");
        assert_eq!(yjx_family(p::VID_WIRED, "SPIRIT"), "spirit");
        assert_eq!(yjx_family(p::VID_WIRED, "ATLAS Lite"), "atlas-lite");
        assert_eq!(yjx_family(p::VID_DONGLE, "2.4G Wireless Mouse"), "nova-ergo-v2");
        assert_eq!(yjx_family(p::VID_WIRED, "2.4G Wireless Mouse"), "spirit");
        assert_eq!(yjx_family(p::VID_WIRED, "NOVA Ergo"), "nova-ergo-v2");
        assert_eq!(yjx_family(p::VID_DONGLE, "NOIR E1"), "noir");
        assert_eq!(yjx_family(p::VID_WIRED, "AJAZZ Mouse"), "ajazz-yjx");
    }

    #[test]
    fn battery_rules() {
        // cable in: charging, and over the cable the level is unknown (mouse reports 100)
        assert_eq!(smooth_battery(bat(Some(100), false), true, true, None), bat(None, true));
        // ... but a level below 100 over the cable is real (seen: cable and dongle both 79)
        assert_eq!(smooth_battery(bat(Some(79), false), true, true, None), bat(Some(79), true));
        // cable in but read through the dongle: keep the level, mark charging (seen on device: 80 % while charging)
        assert_eq!(smooth_battery(bat(Some(80), false), true, false, None), bat(Some(80), true));
        // while charging, small drops are noise, rises are progress
        assert_eq!(smooth_battery(bat(Some(79), false), true, false, Some(&bat(Some(80), true))), bat(Some(80), true));
        assert_eq!(smooth_battery(bat(Some(84), false), true, false, Some(&bat(Some(80), true))), bat(Some(84), true));
        // small rise while discharging is noise
        assert_eq!(smooth_battery(bat(Some(46), false), false, false, Some(&bat(Some(44), false))), bat(Some(44), false));
        // drop is taken as is
        assert_eq!(smooth_battery(bat(Some(43), false), false, false, Some(&bat(Some(44), false))), bat(Some(43), false));
        // big rise (charged elsewhere) and first reading after charging are taken as is
        assert_eq!(smooth_battery(bat(Some(62), false), false, false, Some(&bat(Some(44), false))), bat(Some(62), false));
        assert_eq!(smooth_battery(bat(Some(63), false), false, false, Some(&bat(None, true))), bat(Some(63), false));
    }

    /// Audit B (spirit 380): the flat cable 100 keeps the last known level instead of wiping it, from either phase.
    #[test]
    fn cable_flat_100_keeps_last_level() {
        assert_eq!(smooth_battery(bat(Some(100), false), true, true, Some(&bat(Some(80), true))), bat(Some(80), true).old());
        assert_eq!(smooth_battery(bat(Some(100), false), true, true, Some(&bat(Some(64), false))), bat(Some(64), true).old());
        // a real 100 through the dongle is still taken
        assert_eq!(smooth_battery(bat(Some(100), false), true, false, Some(&bat(Some(98), true))), bat(Some(100), true));
    }

    /// Audit B (spirit 272): a stage notification above the stage count (or above 6) is not a DPI-button event.
    #[test]
    fn stage_notification_bounds() {
        let mut s = Settings { rate_idx: 4, dpi_count: 4, active_stage: 1, dpi: crate::protocol::stages([800; 6]), scroll_reversed: false, debounce_ms: 4, extras: Default::default() };
        assert!(stage_fits(1, Some(&s)) && stage_fits(4, Some(&s)));
        assert!(!stage_fits(5, Some(&s)) && !stage_fits(0, Some(&s)));
        s.dpi_count = 9; // a bogus count still stops at the 6 slots
        assert!(stage_fits(6, Some(&s)) && !stage_fits(7, Some(&s)));
        assert!(stage_fits(6, None) && !stage_fits(7, None) && !stage_fits(200, None));
    }

    fn fw(mouse: &str) -> Firmware {
        let max_dpi = if mouse == "227" { 16000 } else { 12000 };
        Firmware { name: "x".into(), receiver: "r".into(), mouse: mouse.into(), model: "m".into(), max_dpi }
    }

    #[test]
    fn firmware_merge() {
        // mouse asleep: the dongle's bare answer must not replace the known 3315
        assert_eq!(merge_firmware(Some(fw("227")), Some(fw(""))), Some(fw("227")));
        // known replaces anything, unknown replaces unknown or nothing, no reply keeps the old one
        assert_eq!(merge_firmware(Some(fw("")), Some(fw("227"))), Some(fw("227")));
        assert_eq!(merge_firmware(Some(fw("227")), Some(fw("220"))), Some(fw("220")));
        assert_eq!(merge_firmware(None, Some(fw(""))), Some(fw("")));
        assert_eq!(merge_firmware(Some(fw("220")), None), Some(fw("220")));
    }

    /// On the plugged-in Spirit: every profile in turn, one button changed in profile 2 only, then all put back.
    /// Run by hand: `cargo test spirit_profiles_live -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn spirit_profiles_live() {
        let cx = Ctx { shared: Default::default(), on_event: Box::new(|_, _| {}) };
        let mut d = Spirit::default();
        assert!(matches!(d.connect(&cx), Connect::Ok));
        d.read_all(&cx);
        let st = cx.state();
        let (home, set) = (st.profile.expect("profile"), st.settings.expect("settings"));
        println!("profile {home}, {set:?}");
        let mut tables = Vec::new();
        for n in 1..=p::PROFILES {
            d.set_profile(&cx, n).unwrap();
            let st = cx.state();
            assert_eq!((st.profile, st.settings.as_ref()), (Some(n), Some(&set)));
            tables.push(st.buttons.unwrap());
        }
        d.set_profile(&cx, 2).unwrap();
        let mut t = tables[1];
        t[3] = if t[3] == [0x20, 16, 0, 0] { [0x20, 8, 0, 0] } else { [0x20, 16, 0, 0] };
        let wrote = d.apply_buttons(&cx, t);
        let settings_kept = d.apply_settings(&cx, set.clone());
        let still = cx.state().profile;
        d.set_profile(&cx, 1).unwrap();
        let first = cx.state().buttons;
        d.set_profile(&cx, 2).unwrap();
        let second = cx.state().buttons;
        let back = d.apply_buttons(&cx, tables[1]);
        println!("write {wrote:?}, settings {settings_kept:?}, put back {back:?}");
        for n in 1..=p::PROFILES {
            d.set_profile(&cx, n).unwrap();
            assert_eq!(cx.state().buttons.unwrap(), tables[n as usize - 1], "profile {n} restored");
        }
        d.set_profile(&cx, home).unwrap();
        let st = cx.state();
        assert_eq!((st.profile, st.settings), (Some(home), Some(set)));
        d.release();
        assert_eq!((wrote, settings_kept, still), (Ok(()), Ok(()), Some(2)));
        assert_eq!((first, second), (Some(tables[0]), Some(t)));
    }

    #[test]
    fn non_whitelisted_frame_is_an_error() {
        assert!(whitelisted(&p::req_battery()).is_ok());
        let e = whitelisted(&[0u8; 64]).unwrap_err();
        assert!(e.starts_with("frame di luar whitelist"), "{e}");
    }
}
