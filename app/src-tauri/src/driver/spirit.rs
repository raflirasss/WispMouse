//! Press Play Spirit (YJX chip): wired A8A4:2255 / dongle A8A5:2255, config collection MI_02 usage page FF01.
//! Frames and rules live in protocol.rs (pure, tested against device captures); this file does the I/O and the quirks:
//! cable + dongle at once, 0xFF placeholder replies, battery smoothing, the model read while the mouse sleeps.

use std::time::{Duration, Instant};

use super::{Caps, Connect, Ctx, Driver};
use crate::device::Event;
use crate::hid;
use crate::protocol::{self as p, Battery, Button, Firmware, Frame, Settings};

const REPLY_TIMEOUT: Duration = Duration::from_millis(1000);
const MODE_DONGLE: &str = "2.4 GHz";
pub const MODE_CABLE: &str = "Kabel USB";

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
                let raw = Battery { percent: Some(percent), charging };
                let b = smooth_battery(raw, st.cable, false, st.battery.as_ref());
                cx.update(|s| {
                    s.battery = Some(b);
                    s.responding = true;
                });
            }
            None => {}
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
        let set = self.xfer(cx, &p::req_settings()).ok().and_then(|r| p::parse_settings(&r).ok()).map(|(_, s)| s);
        let btn = self.xfer(cx, &p::req_buttons()).ok().and_then(|r| p::parse_buttons(&r).ok());
        let ok = set.is_some();
        cx.update(|s| {
            s.firmware = merge_firmware(s.firmware.take(), fw);
            if bat.is_some() {
                s.battery = bat;
            }
            if set.is_some() {
                s.settings = set;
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
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let max_dpi = cx.state().firmware.map(|f| f.max_dpi).unwrap_or(CAPS.dpi_max);
        let r = self.xfer(cx, &p::req_settings()).map_err(|e| Self::reply_err(e, "baca setting"))?;
        let (mut block, cur) = p::parse_settings(&r)?;
        p::validate_settings(&new, &cur, max_dpi)?;
        block.apply(&new);
        self.xfer(cx, &p::req_write_settings(&block)).map_err(|e| Self::reply_err(e, "tulis setting"))?;
        let st = new.active_stage as usize - 1;
        if new.active_stage != cur.active_stage || new.dpi[st] != cur.dpi[st] {
            self.xfer(cx, &p::req_dpi_live(new.active_stage, new.dpi[st])).map_err(|e| Self::reply_err(e, "terapkan DPI"))?;
        }
        if new.rate_idx != cur.rate_idx {
            self.xfer(cx, &p::req_rate(new.rate_idx)).map_err(|e| Self::reply_err(e, "terapkan polling"))?;
        }
        let r = self.xfer(cx, &p::req_settings()).map_err(|e| Self::reply_err(e, "read-back"))?;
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
        let r = self.xfer(cx, &p::req_buttons()).map_err(|e| Self::reply_err(e, "baca tombol"))?;
        let cur = p::parse_buttons(&r)?;
        p::validate_buttons(&new, &cur)?;
        self.xfer(cx, &p::req_write_buttons(&new)).map_err(|e| Self::reply_err(e, "tulis tombol"))?;
        let r = self.xfer(cx, &p::req_buttons()).map_err(|e| Self::reply_err(e, "read-back tombol"))?;
        let after = p::parse_buttons(&r)?;
        cx.update(|s| {
            s.buttons = Some(after);
            s.error = None;
        });
        if after != new {
            return Err("read-back tombol tidak cocok".into());
        }
        Ok(())
    }

    /// The Hub writes each chunk and waits 30 ms, without waiting for a reply; then the commit frame.
    /// Anything the mouse sends meanwhile (echoes, notifications) is drained and handled as usual.
    fn upload_macro(&mut self, cx: &Ctx, frames: &[Frame]) -> Result<(), String> {
        if frames.iter().any(|f| !p::allowed(f)) {
            return Err("frame macro tidak valid".into());
        }
        for f in frames {
            let Some(dev) = self.dev.as_mut() else { return Err("Mouse tidak terhubung.".into()) };
            let mut out = [0u8; 65];
            out[1..].copy_from_slice(f);
            if let Err(e) = dev.write(&out) {
                self.drop_device(cx, format!("koneksi terputus: {e}"));
                return Err(format!("upload macro: {e}"));
            }
            std::thread::sleep(Duration::from_millis(30));
            self.pump(cx);
        }
        Ok(())
    }
}

/// Which Press Play driver owns an A8A4/A8A5:2255 interface, by its HID product name, with the official Hub's
/// rules (useDevices `match()`): "atlas" -> ATLAS Lite; "nova"/"saturn", or a dongle named "2.4G Wireless Mouse"
/// -> NOVA Ergo v2; anything else (our Spirit: "USB Receiver" / "SPIRIT") -> Spirit.
pub fn yjx_family(vid: u16, product: &str) -> &'static str {
    let n = product.to_lowercase();
    if n.contains("noir") {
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
        b.percent = prev.and_then(|p| p.percent);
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
        Battery { percent: p, charging: c }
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
        assert_eq!(smooth_battery(bat(Some(100), false), true, true, Some(&bat(Some(80), true))), bat(Some(80), true));
        assert_eq!(smooth_battery(bat(Some(100), false), true, true, Some(&bat(Some(64), false))), bat(Some(64), true));
        // a real 100 through the dongle is still taken
        assert_eq!(smooth_battery(bat(Some(100), false), true, false, Some(&bat(Some(98), true))), bat(Some(100), true));
    }

    /// Audit B (spirit 272): a stage notification above the stage count (or above 6) is not a DPI-button event.
    #[test]
    fn stage_notification_bounds() {
        let mut s = Settings { rate_idx: 4, dpi_count: 4, active_stage: 1, dpi: [800; 6], scroll_reversed: false, debounce_ms: 4, extras: Default::default() };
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

    #[test]
    fn non_whitelisted_frame_is_an_error() {
        assert!(whitelisted(&p::req_battery()).is_ok());
        let e = whitelisted(&[0u8; 64]).unwrap_err();
        assert!(e.starts_with("frame di luar whitelist"), "{e}");
    }
}
