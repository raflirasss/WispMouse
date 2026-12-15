//! Press Play IRIS v2 NearLink (363C:EC05 cable, 363C:EC06 NearLink dongle).
//!
//! Protocol: proven from the official Press Play Hub web driver `iris-v2` (useDevices bundle, never run; specs in
//! docs/hub-specs). Nothing here was tried on a real mouse yet (`verified: false`).
//! - vendor collection on usage page 0xFFA0 (`gg=65440`), output report ID 11 with 63 data bytes:
//!   `0B op len payload[len] 00..`  (`function Ah(e,t=[]){..r=new Uint8Array(63);r[0]=e&255,r[1]=n.length&255;..}`)
//! - replies are input reports `op len status payload..` (`jh`: `{opcode:t[0],length:t[1],status:t[2],payload:t.subarray(3)}`),
//!   matched on the echoed opcode; `0x12 ..` frames are notifications (DPI button, battery, detached).
//! - settings are two blocks: a 30-byte config (RD_CFG 0x17 / WR_CFG 0x18) and a 48-byte DPI table of 8 stages
//!   (RD_DPI 0x19 / WR_DPI 0x1A). The Hub writes them read-modify-write and has no save command.
//!
//! What we send is limited by `allowed()`: INFO, RD_CFG, RD_DPI, and WR_DPI + WR_CFG with values the Hub itself
//! writes. Never RESET (0x30), DFU (0xEF), DPI_STAGE (0x22, second byte unknown), buttons (0x15/0x16), macros
//! (0x20/0x21), combo keys (0x1D/0x1E), RGB (0x28), SLEEP (0x14) or the unknown 0x1B/0x1C. No 8000 Hz: the mouse
//! only has 125..1000 Hz.

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, Driver, Extra, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings};

const VID: u16 = 0x363C;
const PID_WIRED: u16 = 0xEC05;
const PID_DONGLE: u16 = 0xEC06;
const USAGE_PAGE: u16 = 0xFFA0;
const MODE_DONGLE: &str = "NearLink";
const MODE_CABLE: &str = "Kabel USB";

pub const RID: u8 = 11;
/// Report ID + 63 data bytes.
pub const LEN: usize = 64;
// opcodes (`Dh={NOTIFY:18,INFO:19,..,RD_CFG:23,WR_CFG:24,RD_DPI:25,WR_DPI:26,..,RESET:48,DFU:239}`)
const NOTIFY: u8 = 0x12;
const INFO: u8 = 0x13;
const RD_CFG: u8 = 0x17;
const WR_CFG: u8 = 0x18;
const RD_DPI: u8 = 0x19;
const WR_DPI: u8 = 0x1A;
// notification codes in byte 2 (`Oh={DPI_STAGE:193,REPORT_RATE:194,POWER:196,SLEEP:198,DETACHED:199}`)
const N_STAGE: u8 = 0xC1;
const N_POWER: u8 = 0xC4;
const N_DETACHED: u8 = 0xC7;

/// Config block length: `Hh=({lcd:e=!1,ble250:t=!1}={})=>30+ +!!t+(e?2:0)`, both flags false for this mouse.
pub const CFG: usize = 30;
/// DPI table: 8 stages of [xLo, yLo, ext, R, G, B] (`zh`/`Bh`).
pub const TABLE: usize = 48;
const STAGES: usize = 8;
/// `active_stage` of a stage that cannot be shown (7 or 8, 6 slots in the window), and `rate_idx` of a polling code
/// the Hub does not know: nothing selected, the stored byte is kept unless the user picks one (as `compx_brands`).
const KEEP: u8 = 0;
/// A write or read-back that was not answered leaves State older than the mouse: it is read again this often.
const RESYNC_EVERY: Duration = Duration::from_secs(10);
/// Error of apply_settings when State was stale: it has just been read again, the user checks and applies again.
const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";
/// A plugged-in id whose config collection (usage page 0xFFA0) is not there.
const NO_CONFIG: &str = "Mouse terdeteksi, tapi interface konfigurasinya tidak ditemukan (coba colok ulang)";

// config offsets (`R={REPORT_RATE:0,USB_REPORT_RATE:1,DPI_COUNT:2,DPI_STAGE:3,LOD:6,DEBOUNCE:7,MOTION_SYNC:8,
// LINEAR_CORRECTION:10,RIPPLE:11,PERFORMANCE_MODE:15,SLEEP_TIME:25,RGB_EFFECT:27,..}`); all other bytes are kept.
const C_RATE: usize = 0; // used while wireless
const C_USB_RATE: usize = 1; // used over the cable (`separateWiredRate:!0`)
const C_COUNT: usize = 2;
const C_STAGE: usize = 3; // 0-based
const C_LOD: usize = 6;
const C_DEBOUNCE: usize = 7;
const C_MOTION_SYNC: usize = 8;
const C_LINEAR: usize = 10;
const C_RIPPLE: usize = 11;
const C_PERF: usize = 15; // inverted: 0 = on (`performanceMode:t[R.PERFORMANCE_MODE]===0`)
const C_SLEEP: usize = 25;

const DPI_MIN: u16 = 50;
const DPI_MAX: u16 = 26000; // `Fh=26e3`
const DPI_STEP: u16 = 50;

/// Hub timings: 100 ms after every send (`xg=100`), 80 ms between reads (`Sg=80`), 2 s reply timeout.
const AFTER_SEND: Duration = Duration::from_millis(100);
const BETWEEN_READS: Duration = Duration::from_millis(80);
const REPLY_TIMEOUT: Duration = Duration::from_millis(2000);
/// The Hub's 2 tries x 2 s for settings and the first read; the battery / wake-up probe tries once, briefly, so a
/// silent mouse does not block the worker for ~4.3 s each time.
const FULL: (u32, Duration) = (2, REPLY_TIMEOUT);
const QUICK: (u32, Duration) = (1, Duration::from_millis(400));
/// Most queued input reports read in one go (pump / drain).
const MAX_QUEUED: usize = 64;
/// INFO payload bytes we use (p0..p16, `mg`).
const INFO_LEN: usize = 17;

/// (Settings.extras key, config offset) of `CAPS.extras`.
const EXTRAS: &[(&str, usize)] = &[
    ("lod", C_LOD),
    ("motion_sync", C_MOTION_SYNC),
    ("linear_correction", C_LINEAR),
    ("ripple", C_RIPPLE),
    ("performance", C_PERF),
    ("sleep", C_SLEEP),
];

// option lists of the Hub (`Wh` LOD, `Gh` ripple, `Kh` sleep in 10 s units)
const LOD: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
const RIPPLE: &[(u16, &str)] = &[(2, "Otomatis"), (1, "Nyala"), (0, "Mati")];
const PERF: &[(u16, &str)] = &[(0, "Nyala"), (1, "Mati")];
const SLEEP: &[(u16, &str)] =
    &[(1, "10 dtk"), (3, "30 dtk"), (6, "1 mnt"), (12, "2 mnt"), (18, "3 mnt"), (90, "15 mnt"), (180, "30 mnt")];

static EXTRAS_CAPS: [Extra; 6] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
    Extra { key: "linear_correction", label: "Koreksi linear", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: RIPPLE },
    Extra { key: "performance", label: "Mode performa tinggi", options: PERF },
    Extra { key: "sleep", label: "Tidur setelah", options: SLEEP },
];

pub static CAPS: Caps = Caps {
    id: "iris-v2",
    name: "IRIS v2",
    models: &["IRIS v2 NearLink"],
    verified: false,
    settings: true,
    dpi_min: DPI_MIN,
    dpi_max: DPI_MAX,
    dpi_step: DPI_STEP,
    // `Uh=[{value:1,hz:1e3},{value:2,hz:500},{value:4,hz:250},{value:8,hz:125}]`: no 2000/4000/8000 Hz
    rates_hz: &[125, 250, 500, 1000],
    // the Hub's debounce option list is in a view we do not have, so debounce is shown but never written
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &[],
    // the DPI table holds 8 stages (count byte 1..8); the window shows the first 6
    max_stages: STAGES as u8,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: true,
    extras: &EXTRAS_CAPS,
    reset: false,
    official_app: None,
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    // `_g=[{vendorId:13884,productId:60421},{vendorId:13884,productId:60422}]`
    usb_ids: &[(VID, PID_WIRED), (VID, PID_DONGLE)],
};

// ---------- frames ----------

fn frame(op: u8, payload: &[u8]) -> [u8; LEN] {
    let mut f = [0u8; LEN];
    f[0] = RID;
    f[1] = op;
    f[2] = payload.len() as u8;
    f[3..3 + payload.len()].copy_from_slice(payload);
    f
}

pub fn req_info() -> [u8; LEN] {
    frame(INFO, &[])
}
pub fn req_read_cfg() -> [u8; LEN] {
    frame(RD_CFG, &[])
}
pub fn req_read_dpi() -> [u8; LEN] {
    frame(RD_DPI, &[])
}
pub fn req_write_dpi(table: &[u8; TABLE]) -> [u8; LEN] {
    frame(WR_DPI, table)
}
pub fn req_write_cfg(cfg: &[u8; CFG]) -> [u8; LEN] {
    frame(WR_CFG, cfg)
}

/// Polling code -> Hz (`Uh`).
fn rate_hz(code: u8) -> Option<u16> {
    matches!(code, 1 | 2 | 4 | 8).then(|| 1000 / code as u16)
}

/// One DPI stage as the Hub encodes it (`Lh`): code = dpi/50 - 1, low bytes for X and Y, bits 8+ of X in ext
/// bits 6-7 and of Y in ext bits 2-3. `dpiEx:(r&3840)>>8<<6|(i&3840)>>8<<2`
pub fn encode_stage(x: u16, y: u16) -> [u8; 3] {
    let (rx, ry) = (x / DPI_STEP - 1, y / DPI_STEP - 1);
    [rx as u8, ry as u8, ((((rx & 0xF00) >> 8) << 6) | (((ry & 0xF00) >> 8) << 2)) as u8]
}

/// (X, Y) of a stage exactly as stored (`Rh`: `i=n>>6<<8|e,a=(n&15)>>2<<8|t;return{x:(i+1)*r,y:(a+1)*r}`).
fn decode_raw(s: &[u8]) -> (u32, u32) {
    let x = ((s[2] as u32 >> 6) << 8 | s[0] as u32) + 1;
    let y = (((s[2] as u32 & 15) >> 2) << 8 | s[1] as u32) + 1;
    (x * DPI_STEP as u32, y * DPI_STEP as u32)
}

/// Stored (X, Y) when the stage is exactly what `encode_stage` would write: no stray ext bits, inside 50..26000.
pub fn decode_stage(s: &[u8]) -> Option<(u16, u16)> {
    let (x, y) = decode_raw(s);
    let ok = |d: u32| (DPI_MIN as u32..=DPI_MAX as u32).contains(&d);
    (s[2] & 0x33 == 0 && ok(x) && ok(y)).then_some((x as u16, y as u16))
}

/// What the Hub shows for a stage (`Ih=e=>Math.max(50,Math.min(Fh,Math.round(e/50)*50))` on the X value).
fn shown_dpi(s: &[u8]) -> u16 {
    decode_raw(s).0.clamp(DPI_MIN as u32, DPI_MAX as u32) as u16
}

/// Config sanity of the Hub (`wg(e){return e.dpiCount>=1&&e.dpiCount<=8&&e.dpiStage<e.dpiCount&&e.debounce<=100}`).
pub fn cfg_sane(c: &[u8]) -> bool {
    (1..=8).contains(&c[C_COUNT]) && c[C_STAGE] < c[C_COUNT] && c[C_DEBOUNCE] <= 100
}

fn option_ok(key: &str, v: u8) -> bool {
    CAPS.extras.iter().find(|x| x.key == key).is_some_and(|x| x.options.iter().any(|(w, _)| *w == v as u16))
}

/// The only frames this driver sends.
/// - reads: INFO / RD_CFG / RD_DPI with no payload (`this.request(Dh.INFO)` etc. in `readAll`);
/// - WR_DPI: the full 8-stage table (`writeDpiTable(e){return this.send(Dh.WR_DPI,Bh(e))}`), every stage encoded
///   like `Lh` would (in range, no stray bits);
/// - WR_CFG: the 30-byte config (`writeConfig(e){return this.send(Dh.WR_CFG,Zh(e,..))}`) with only rates/values
///   the Hub offers in the fields it maps and passing the Hub's own sanity check.
pub fn allowed(f: &[u8; LEN]) -> bool {
    if f[0] != RID {
        return false;
    }
    let len = f[2] as usize;
    if len > LEN - 3 || f[3 + len..].iter().any(|&b| b != 0) {
        return false;
    }
    let p = &f[3..3 + len];
    match f[1] {
        INFO | RD_CFG | RD_DPI => len == 0,
        WR_DPI => len == TABLE && p.chunks(6).all(|s| decode_stage(s).is_some()),
        WR_CFG => {
            len == CFG
                && cfg_sane(p)
                && rate_hz(p[C_RATE]).is_some()
                && rate_hz(p[C_USB_RATE]).is_some()
                && EXTRAS.iter().all(|&(k, a)| option_ok(k, p[a]))
        }
        _ => false,
    }
}

/// INFO reply payload (`mg`): p0 mode, p7/p8 receiver fw, p9/p10 mouse fw, p13 charging, p14 battery %,
/// p16 == 1 wireless connected.
#[derive(Clone, Debug, PartialEq)]
pub struct Info {
    pub wireless: bool,
    pub battery: Battery,
    pub receiver: String,
    pub mouse: String,
}

/// Firmware text like the Hub (`pg=(e,t)=>({text:\`${t}.${e>>4&15}.${e&15}\`})`).
fn fw_text(lo: u8, hi: u8) -> String {
    format!("{hi}.{}.{}", lo >> 4, lo & 15)
}

/// `n=t[14],r=t[16]===1; battery:{percent:n,charging:r||n>=100?!1:t[13]===1}`. `cable`: the cable is plugged in.
/// The Hub's rule hides charging at 100 % and while wireless; a plugged cable charges anyway (so "full" and
/// "unplug" fire at 100 % on the cable): charging = the Hub's flag or the cable. 0 % is no reading (percent None).
pub fn parse_info(p: &[u8], cable: bool) -> Info {
    let wireless = p[16] == 1;
    let pct = p[14];
    Info {
        wireless,
        battery: Battery {
            percent: (1..=100).contains(&pct).then_some(pct),
            charging: (!(wireless || pct >= 100) && p[13] == 1) || cable,
        },
        receiver: fw_text(p[7], p[8]),
        mouse: fw_text(p[9], p[10]),
    }
}

/// Settings in the window from the config and DPI table. The mouse has up to 8 stages, Settings 6: the first
/// `min(count, 6)` are shown; stages 7-8 and the stored count stay as they are (never written by us).
pub fn parse(cfg: &[u8; CFG], table: &[u8; TABLE], wireless: bool) -> Settings {
    let count = cfg[C_COUNT].clamp(1, 8);
    let dpi_count = count.min(6);
    let mut dpi = [0u16; 6];
    for (n, d) in dpi.iter_mut().enumerate().take(dpi_count as usize) {
        *d = shown_dpi(&table[n * 6..n * 6 + 3]);
    }
    let code = cfg[if wireless { C_RATE } else { C_USB_RATE }];
    // an unknown code is KEEP (the Hub would show its default 1000 Hz, a pick of which would then be a no-op);
    // it is only written if the user picks a rate
    let rate_idx = rate_hz(code).and_then(|hz| CAPS.rates_hz.iter().position(|&r| r == hz)).map_or(KEEP, |i| i as u8 + 1);
    let extras = EXTRAS
        .iter()
        .filter(|&&(k, a)| option_ok(k, cfg[a]))
        .map(|&(k, a)| (k.to_string(), cfg[a] as u16))
        .collect();
    Settings {
        rate_idx,
        dpi_count,
        // a stored stage beyond the shown ones (7/8) is KEEP: nothing selected, kept unless the user picks one
        active_stage: if cfg[C_STAGE] < dpi_count { cfg[C_STAGE] + 1 } else { KEEP },
        dpi,
        scroll_reversed: false,
        debounce_ms: cfg[C_DEBOUNCE],
        extras,
    }
}

/// Config and DPI table with `new` written in; only what differs from `parse(cfg, table)` is touched, every other
/// byte is kept from the read. A changed stage gets the new X; Y follows when X and Y were equal, else Y is kept
/// (the Hub's instant DPI keeps Y: `{...e,dpi:t.value,dpiY:r.dpiY?.[n]??t.value}`).
pub fn patch(
    cfg: &[u8; CFG],
    table: &[u8; TABLE],
    wireless: bool,
    new: &Settings,
) -> Result<([u8; CFG], [u8; TABLE]), String> {
    let cur = parse(cfg, table, wireless);
    let (mut c, mut t) = (*cfg, *table);
    // rate: 0 (KEEP) keeps the stored byte; 1..4 is a pick, compared with the STORED code (which may be unknown)
    if new.rate_idx != KEEP {
        let hz = *CAPS.rates_hz.get(new.rate_idx as usize - 1).ok_or("polling rate tidak valid")?;
        // wireless -> reportRate, cable -> usbReportRate (`n_=(e,t)=>{e.wirelessConnected?e.reportRate=t:e.usbReportRate=t}`)
        c[if wireless { C_RATE } else { C_USB_RATE }] = (1000 / hz) as u8;
    }
    // stage: 0 (KEEP) keeps the stored byte; 1..count is a pick, compared with the STORED stage (which may be 7/8)
    if new.active_stage != KEEP {
        if !(1..=cur.dpi_count).contains(&new.active_stage) {
            return Err(format!("stage aktif harus 1..{}", cur.dpi_count));
        }
        if cfg[C_STAGE] != new.active_stage - 1 {
            c[C_STAGE] = new.active_stage - 1;
        }
    }
    for n in 0..cur.dpi_count as usize {
        if new.dpi[n] == cur.dpi[n] {
            continue;
        }
        let d = new.dpi[n];
        if !(DPI_MIN..=DPI_MAX).contains(&d) || d % DPI_STEP != 0 {
            return Err(format!("DPI stage {} harus {DPI_MIN}..{DPI_MAX} kelipatan {DPI_STEP}", n + 1));
        }
        let s = &mut t[n * 6..n * 6 + 3];
        let (x, y) = decode_raw(s);
        let y = if x == y { d } else { y.clamp(DPI_MIN as u32, DPI_MAX as u32) as u16 };
        s.copy_from_slice(&encode_stage(d, y));
    }
    if new.debounce_ms != cur.debounce_ms {
        return Err("Debounce mouse ini belum bisa diubah dari Wispmouse.".into());
    }
    for &(k, a) in EXTRAS {
        if let Some(&v) = new.extras.get(k) {
            if cur.extras.get(k) != Some(&v) {
                if v > 255 || !option_ok(k, v as u8) {
                    return Err(format!("nilai {v} tidak valid untuk {k}"));
                }
                c[a] = v as u8;
            }
        }
    }
    Ok((c, t))
}

/// `new` for `check_settings`, which wants a stage 1..count and a rate: `KEEP` (0) keeps the stored value, so a
/// valid one stands in for it, only for the check (`patch` handles KEEP itself).
fn for_check(new: &Settings) -> Settings {
    let mut s = new.clone();
    if s.active_stage == KEEP {
        s.active_stage = 1;
    }
    if s.rate_idx == KEEP {
        s.rate_idx = 1;
    }
    s
}

/// The two write frames of an apply (the Hub's `writeStages`: WR_DPI, then WR_CFG). Both are checked against the
/// whitelist before either is sent, so a refused config never leaves the DPI table written on its own.
pub fn write_frames(cfg: &[u8; CFG], table: &[u8; TABLE]) -> Result<[[u8; LEN]; 2], String> {
    let frames = [req_write_dpi(table), req_write_cfg(cfg)];
    match frames.iter().find(|f| !allowed(f)) {
        Some(f) => Err(format!("frame {:02X?} tidak ada di whitelist IRIS v2", &f[..3])),
        None => Ok(frames),
    }
}

/// The bytes the read-back must show after a write: the fields we may change, and the DPI bytes of every stage
/// (like the Hub's `Vh`, which compares bytes [i*6], [i*6+1], [i*6+2]).
fn same_settings(a: (&[u8; CFG], &[u8; TABLE]), b: (&[u8; CFG], &[u8; TABLE])) -> bool {
    let fields = [C_RATE, C_USB_RATE, C_COUNT, C_STAGE, C_DEBOUNCE];
    fields.iter().chain(EXTRAS.iter().map(|(_, o)| o)).all(|&o| a.0[o] == b.0[o])
        && (0..STAGES).all(|n| a.1[n * 6..n * 6 + 3] == b.1[n * 6..n * 6 + 3])
}

/// A notification frame (`0x12`, code in byte 2, `hg`).
#[derive(Clone, Debug, PartialEq)]
pub enum Note {
    /// 0-based stage (`case Oh.DPI_STAGE:return{kind:\`dpiStage\`,stage:t[0]}`)
    Stage(u8),
    /// `case Oh.POWER:return{kind:\`power\`,percent:t[0],charging:!t[1]&&!!t[2]}`
    Power(Battery),
    /// The mouse left the dongle (`case Oh.DETACHED`), the Hub drops the connection on any such frame.
    Detached,
}

pub fn parse_note(d: &[u8]) -> Option<Note> {
    if d.len() < 6 || d[0] != NOTIFY {
        return None;
    }
    match d[2] {
        N_STAGE => Some(Note::Stage(d[3])),
        // 0 % is no reading (percent None), as in `parse_info`
        N_POWER => Some(Note::Power(Battery { percent: (1..=100).contains(&d[3]).then_some(d[3]), charging: d[4] == 0 && d[5] != 0 })),
        N_DETACHED => Some(Note::Detached),
        _ => None,
    }
}

// ---------- driver ----------

#[derive(Default)]
pub struct IrisV2 {
    dev: Option<hid::Device>,
    dongle: bool,
    /// (dongle present, cable present) when opened.
    present: (bool, bool),
    /// Notifications that came in while waiting for a reply.
    notes: Vec<Note>,
    /// A write or read-back was not answered: State may be older than the mouse; read it again from then on.
    resync: Option<Instant>,
}

/// A battery reading with the cable folded into charging and, when it has no percent, the last known one kept.
fn with_state(mut b: Battery, st: &crate::device::State) -> Battery {
    b.charging |= st.cable;
    if b.percent.is_none() {
        b.percent = st.battery.as_ref().and_then(|x| x.percent);
    }
    b
}

fn scan() -> (bool, bool) {
    (hid::present(VID, PID_DONGLE), hid::present(VID, PID_WIRED))
}

impl IrisV2 {
    /// Reads what is already queued (no waiting): notifications are kept, stale replies dropped. The Hub only
    /// matches replies to a request that is pending (`Fd.handle`), so an old reply must not answer a new request.
    fn drain(&mut self) -> Result<(), String> {
        let mut buf = [0u8; 128];
        for _ in 0..MAX_QUEUED {
            let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
            let n = dev.read_timeout(&mut buf, 0)?;
            if n == 0 {
                break;
            }
            if let Some(note) = parse_note(&buf[1..n.max(1)]) {
                self.notes.push(note);
            }
        }
        Ok(())
    }

    /// Sends one whitelisted frame and waits for the reply with the same opcode.
    /// Returns the reply data without the report ID ([op, len, status, payload..]) and how many bytes came in.
    /// `(tries, timeout)`: FULL for the Hub's waits, QUICK for the battery probe.
    fn request_with(&mut self, f: &[u8; LEN], (tries, wait): (u32, Duration)) -> Result<([u8; LEN - 1], usize), String> {
        for attempt in 0..tries {
            if attempt > 0 {
                sleep(Duration::from_millis(120)); // `P=async(e,t=2,n=120)=>..`
            }
            self.drain()?;
            self.send(f)?;
            let end = Instant::now() + wait;
            let mut buf = [0u8; 128];
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
                let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
                if n == 0 {
                    break;
                }
                // input report: ID byte first (its value is not checked, like the Hub), then the data
                let d = &buf[1..n.max(1)];
                if let Some(note) = parse_note(d) {
                    self.notes.push(note);
                } else if d.first() == Some(&f[1]) {
                    let got = d.len().min(LEN - 1);
                    let mut out = [0u8; LEN - 1];
                    out[..got].copy_from_slice(&d[..got]);
                    return Ok((out, got));
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    /// Sends one whitelisted frame without waiting for a reply (the Hub's `send`), then the Hub's 100 ms pause.
    fn send(&mut self, f: &[u8; LEN]) -> Result<(), String> {
        if !allowed(f) {
            return Err(format!("frame {:02X?} tidak ada di whitelist IRIS v2", &f[..3]));
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        dev.write_report(RID, &f[1..])?;
        sleep(AFTER_SEND);
        Ok(())
    }

    /// A request whose reply must hold at least `need` payload bytes (a short report would read as zeros).
    fn request_payload(&mut self, f: &[u8; LEN], need: usize) -> Result<[u8; LEN - 1], String> {
        self.request_payload_with(f, need, FULL)
    }

    fn request_payload_with(&mut self, f: &[u8; LEN], need: usize, t: (u32, Duration)) -> Result<[u8; LEN - 1], String> {
        let (r, got) = self.request_with(f, t)?;
        if got < 3 + need {
            return Err(format!("jawaban mouse terlalu pendek ({got} byte)"));
        }
        Ok(r)
    }

    fn read_info(&mut self, cx: &Ctx, t: (u32, Duration)) -> Result<Info, String> {
        let r = self.request_payload_with(&req_info(), INFO_LEN, t)?;
        // p16 (talking through the dongle) is re-read before every write: it picks the rate byte
        let st = cx.state();
        let mut info = parse_info(&r[3..], st.cable);
        info.battery = with_state(info.battery, &st);
        Ok(info)
    }

    /// A pending re-read (after an unanswered write / read-back) when due; again after RESYNC_EVERY if not answered.
    fn resync_due(&mut self, cx: &Ctx) {
        if !self.resync.is_some_and(|t| Instant::now() >= t) {
            return;
        }
        let read = self.read_info(cx, QUICK).and_then(|i| Ok((i.wireless, self.read_blocks()?)));
        match read {
            Ok((wireless, (cfg, table))) if !self.dongle || wireless => {
                let set = parse(&cfg, &table, wireless);
                cx.update(|s| {
                    s.settings = Some(set);
                    s.responding = true;
                });
                self.resync = None;
            }
            _ => self.resync = Some(Instant::now() + RESYNC_EVERY),
        }
    }

    /// Config and DPI table, as `readAll` reads them (RD_CFG with the sanity check, then RD_DPI).
    fn read_blocks(&mut self) -> Result<([u8; CFG], [u8; TABLE]), String> {
        let mut cfg = [0u8; CFG];
        let mut ok = false;
        for _ in 0..2 {
            let r = self.request_payload(&req_read_cfg(), CFG)?;
            cfg.copy_from_slice(&r[3..3 + CFG]);
            if cfg_sane(&cfg) {
                ok = true;
                break;
            }
            sleep(Duration::from_millis(120));
        }
        if !ok {
            return Err("blok setting dari mouse tidak masuk akal".into());
        }
        sleep(BETWEEN_READS);
        let r = self.request_payload(&req_read_dpi(), TABLE)?;
        let mut table = [0u8; TABLE];
        table.copy_from_slice(&r[3..3 + TABLE]);
        Ok((cfg, table))
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }

    fn handle_notes(&mut self, cx: &Ctx) {
        for note in std::mem::take(&mut self.notes) {
            match note {
                Note::Stage(s) => {
                    let Some(count) = cx.state().settings.map(|s| s.dpi_count) else { continue };
                    let stage = s.saturating_add(1);
                    if stage > count {
                        // a stage beyond the shown ones (7/8): State shows what parse shows for it (KEEP), no popup
                        cx.update(|st| {
                            if let Some(set) = st.settings.as_mut() {
                                set.active_stage = KEEP;
                            }
                            st.responding = true;
                        });
                        continue;
                    }
                    cx.update_event(
                        |st| {
                            if let Some(set) = st.settings.as_mut() {
                                set.active_stage = stage;
                            }
                            st.responding = true;
                        },
                        Event::DpiButton(stage),
                    );
                }
                Note::Power(b) => cx.update(|s| s.battery = Some(with_state(b, s))),
                Note::Detached => cx.update(|s| s.responding = false),
            }
        }
    }
}

impl Driver for IrisV2 {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let (dongle, cable) = scan();
        if !dongle && !cable {
            return Connect::Absent;
        }
        // cable first: it reaches the mouse directly even while the dongle is plugged in
        let mut last_err = None;
        for (pid, is_dongle) in [(PID_WIRED, false), (PID_DONGLE, true)] {
            let Some(path) = hid::find_collection(VID, pid, None, USAGE_PAGE, None) else { continue };
            match hid::Device::open(&path) {
                Ok(d) => {
                    self.dev = Some(d);
                    self.dongle = is_dongle;
                    self.present = (dongle, cable);
                    self.notes.clear();
                    self.resync = None;
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = false;
                        s.cable = cable;
                        s.mode = Some(if is_dongle { MODE_DONGLE } else { MODE_CABLE }.into());
                        s.error = None;
                    });
                    return Connect::Ok;
                }
                Err(e) => last_err = Some(e),
            }
        }
        match last_err {
            Some(e) => {
                cx.update(|s| s.error = Some(format!("gagal membuka device: {e}")));
                Connect::Failed
            }
            None => {
                // the id is plugged in (no other driver has VID 363C) but its config collection is not there
                cx.update(|s| s.error = Some(NO_CONFIG.into()));
                Connect::Absent
            }
        }
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
    }

    fn plug_changed(&mut self) -> bool {
        self.present != scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        let info = match self.read_info(cx, FULL) {
            Ok(i) => i,
            Err(_) => {
                cx.update(|s| s.responding = false);
                return;
            }
        };
        // through the dongle with the mouse off / asleep: nothing more to read
        if self.dongle && !info.wireless {
            cx.update(|s| s.responding = false);
            return;
        }
        sleep(BETWEEN_READS);
        let (cfg, table) = match self.read_blocks() {
            Ok(b) => b,
            Err(e) => {
                cx.update(|s| {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                });
                return;
            }
        };
        let set = parse(&cfg, &table, info.wireless);
        let dongle = self.dongle;
        cx.update(|s| {
            s.firmware = Some(Firmware {
                name: format!("IRIS v2 NearLink v{}", info.mouse),
                receiver: if dongle { info.receiver.clone() } else { String::new() },
                mouse: info.mouse.clone(),
                model: CAPS.models[0].into(),
                max_dpi: DPI_MAX,
            });
            s.battery = Some(info.battery.clone());
            s.settings = Some(set);
            s.responding = true;
            s.error = None;
        });
        self.resync = None;
    }

    /// Battery / wake-up tick: one short try.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        let info = self.read_info(cx, QUICK).ok()?;
        (!self.dongle || info.wireless).then_some(info.battery)
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 128];
        // bounded, so a device that never stops sending cannot keep the worker here
        for _ in 0..MAX_QUEUED {
            let Some(dev) = self.dev.as_mut() else { return };
            match dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(n) => {
                    if let Some(note) = parse_note(&buf[1..n.max(1)]) {
                        self.notes.push(note);
                    }
                }
                Err(e) => return self.drop_device(cx, format!("koneksi terputus: {e}")),
            }
        }
        self.handle_notes(cx);
        self.resync_due(cx);
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        // always start from what the mouse holds now (and which rate byte is in use)
        let info = self.read_info(cx, FULL).map_err(|e| format!("baca setting gagal: {e}"))?;
        if self.dongle && !info.wireless {
            return Err("Mouse tidak terhubung ke dongle NearLink.".into());
        }
        sleep(BETWEEN_READS);
        let (cfg, table) = self.read_blocks().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = parse(&cfg, &table, info.wireless);
        // `new` was built from State: after an unanswered write it may be older than the mouse, so nothing is
        // written on top of it; State is set from this read and the user applies again
        if self.resync.is_some() {
            cx.update(|s| {
                s.settings = Some(cur);
                s.responding = true;
            });
            self.resync = None;
            return Err(STALE.into());
        }
        check_settings(&CAPS, DPI_MAX, &for_check(&new), &cur)?;
        let (want_cfg, want_table) = patch(&cfg, &table, info.wireless, &new)?;
        if want_cfg == cfg && want_table == table {
            cx.update(|s| s.settings = Some(cur));
            return Ok(());
        }
        // both frames pass the whitelist before either is sent (a refused WR_CFG must not follow a sent WR_DPI)
        let [wr_dpi, wr_cfg] = write_frames(&want_cfg, &want_table).map_err(|e| format!("tulis setting gagal: {e}"))?;
        // the Hub's writeStages: WR_DPI, extra 100 ms, WR_CFG, read back; 2 attempts. A send or read-back that
        // fails after WR_DPI may leave a partial write: State is marked for a re-read before the error goes out.
        let mut last = (cfg, table);
        let mut ok = false;
        for _ in 0..2 {
            let r = (|| -> Result<([u8; CFG], [u8; TABLE]), String> {
                self.send(&wr_dpi).map_err(|e| format!("tulis setting gagal: {e}"))?;
                sleep(AFTER_SEND);
                self.send(&wr_cfg).map_err(|e| format!("tulis setting gagal: {e}"))?;
                self.read_blocks().map_err(|e| format!("read-back gagal: {e}"))
            })();
            last = r.inspect_err(|_| self.resync = Some(Instant::now()))?;
            if same_settings((&last.0, &last.1), (&want_cfg, &want_table)) {
                ok = true;
                break;
            }
        }
        let set = parse(&last.0, &last.1, info.wireless);
        cx.update(|s| {
            s.settings = Some(set);
            s.responding = true;
            s.error = None;
        });
        self.handle_notes(cx);
        if ok {
            Ok(())
        } else {
            Err("read-back tidak cocok dengan yang ditulis".into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(f: &[u8]) -> String {
        f.iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }

    /// Hub defaults (`i_=[400,800,1200,1600,2400,3200,5e3,8e3]`, colours `a_`) as the table `Bh` builds.
    fn default_table() -> [u8; TABLE] {
        let dpi = [400, 800, 1200, 1600, 2400, 3200, 5000, 8000];
        let rgb = [[255, 0, 0], [0, 255, 0], [0, 0, 255], [255, 255, 0], [0, 255, 255], [255, 0, 255], [255, 165, 0], [128, 0, 128]];
        let mut t = [0u8; TABLE];
        for n in 0..STAGES {
            t[n * 6..n * 6 + 3].copy_from_slice(&encode_stage(dpi[n], dpi[n]));
            t[n * 6 + 3..n * 6 + 6].copy_from_slice(&rgb[n]);
        }
        t
    }

    /// A config with odd values in every byte the Hub does not map (they must survive every write).
    fn sample_cfg() -> [u8; CFG] {
        let mut c = [0u8; CFG];
        c.copy_from_slice(&[
            1, 1, 8, 2, 0xAA, 0xBB, 1, 8, 1, 0xCC, 1, 2, 0xD1, 0xD2, 0xD3, 0, 0xE0, 0xE1, 0xE2, 0xE3, 0xE4, 0xE5, 0xE6,
            0xE7, 0xE8, 12, 0xF0, 1, 128, 3,
        ]);
        c
    }

    /// Frames byte for byte as the Hub builds them (`Ah` + `sendReport(11,..)`), recomputed by hand from `Ah`,
    /// `Lh`/`Bh` and `Xh`/`Zh`.
    #[test]
    fn frames_match_official() {
        let zeros = |f: &[u8; LEN], from: usize| f[from..].iter().all(|&b| b == 0);
        for (f, h) in [(req_info(), "0B 13 00"), (req_read_cfg(), "0B 17 00"), (req_read_dpi(), "0B 19 00")] {
            assert_eq!(hex(&f[..3]), h);
            assert!(zeros(&f, 3) && allowed(&f));
        }
        // WR_DPI with the Hub's default stages: `writeDpiTable(e){return this.send(Dh.WR_DPI,Bh(e))}`
        let f = req_write_dpi(&default_table());
        assert_eq!(
            hex(&f[..51]),
            "0B 1A 30 07 07 00 FF 00 00 0F 0F 00 00 FF 00 17 17 00 00 00 FF 1F 1F 00 FF FF 00 2F 2F 00 00 FF FF \
             3F 3F 00 FF 00 FF 63 63 00 FF A5 00 9F 9F 00 80 00 80"
        );
        assert!(zeros(&f, 51) && allowed(&f));
        // WR_CFG: `Zh(Xh(raw))` gives raw back, LOD 2 changes byte 6 only
        let mut c = sample_cfg();
        c[C_LOD] = 2;
        let f = req_write_cfg(&c);
        assert_eq!(
            hex(&f[..33]),
            "0B 18 1E 01 01 08 02 AA BB 02 08 01 CC 01 02 D1 D2 D3 00 E0 E1 E2 E3 E4 E5 E6 E7 E8 0C F0 01 80 03"
        );
        assert!(zeros(&f, 33) && allowed(&f));
    }

    /// `Lh` examples (recomputed): 800 -> 0F 0F 00, 12850 -> 00 00 44, 26000 -> 07 07 88.
    #[test]
    fn dpi_encoding() {
        let cases: &[(u16, u16, [u8; 3])] = &[
            (50, 50, [0x00, 0x00, 0x00]),
            (400, 400, [0x07, 0x07, 0x00]),
            (800, 800, [0x0F, 0x0F, 0x00]),
            (12800, 12800, [0xFF, 0xFF, 0x00]),
            (12850, 12850, [0x00, 0x00, 0x44]),
            (26000, 26000, [0x07, 0x07, 0x88]),
            (1600, 800, [0x1F, 0x0F, 0x00]),
            (26000, 400, [0x07, 0x07, 0x80]),
        ];
        for &(x, y, b) in cases {
            assert_eq!(encode_stage(x, y), b, "{x}/{y}");
            assert_eq!(decode_stage(&b), Some((x, y)), "{x}/{y}");
        }
        // stray ext bits or above 26000: not something the Hub would write
        assert_eq!(decode_stage(&[0x07, 0x07, 0x89]), None);
        assert_eq!(decode_stage(&[0x08, 0x08, 0x88]), None);
        assert_eq!(decode_stage(&[0xFF, 0xFF, 0xFF]), None);
    }

    #[test]
    fn whitelist() {
        // never: RESET (0B 30 01 FF), DFU, DPI_STAGE, RGB, buttons, macros, combo, sleep, unknown opcodes
        for op in [0x12, 0x14, 0x15, 0x16, 0x1B, 0x1C, 0x1D, 0x1E, 0x20, 0x21, 0x22, 0x28, 0x30, 0xEF, 0x00, 0xFF] {
            assert!(!allowed(&frame(op, &[])), "op {op:02X}");
        }
        assert!(!allowed(&frame(0x30, &[0xFF])));
        assert!(!allowed(&frame(0x22, &[1, 0])));
        // reads carry no payload, padding stays zero, report ID 11 only
        assert!(!allowed(&frame(INFO, &[0])));
        let mut f = req_info();
        f[63] = 1;
        assert!(!allowed(&f));
        let mut f = req_info();
        f[0] = 8;
        assert!(!allowed(&f));
        // WR_CFG: only the Hub's rates (no 0, 2000/4000/8000-style codes), sane count/stage/debounce, option values
        let good = sample_cfg();
        assert!(allowed(&req_write_cfg(&good)));
        let bad = |o: usize, v: u8| {
            let mut c = good;
            c[o] = v;
            !allowed(&req_write_cfg(&c))
        };
        for v in [0, 3, 16, 32, 64, 0x80] {
            assert!(bad(C_RATE, v) && bad(C_USB_RATE, v), "rate code {v}");
        }
        assert!(bad(C_COUNT, 0) && bad(C_COUNT, 9) && bad(C_STAGE, 8) && bad(C_DEBOUNCE, 101));
        assert!(bad(C_LOD, 3) && bad(C_MOTION_SYNC, 2) && bad(C_RIPPLE, 3) && bad(C_PERF, 2) && bad(C_SLEEP, 2));
        assert!(!allowed(&frame(WR_CFG, &good[..29])));
        // WR_DPI: all 8 stages valid, full length
        let mut t = default_table();
        assert!(allowed(&req_write_dpi(&t)));
        t[7 * 6..7 * 6 + 3].copy_from_slice(&[0x08, 0x08, 0x88]); // 26050
        assert!(!allowed(&req_write_dpi(&t)));
        assert!(!allowed(&frame(WR_DPI, &default_table()[..42])));
    }

    #[test]
    fn read_modify_write() {
        let (cfg, table) = (sample_cfg(), default_table());
        // over the cable: usbReportRate (byte 1); 8 stages -> 6 shown, stage byte 2 -> stage 3
        let s = parse(&cfg, &table, false);
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms), (4, 6, 3, 8));
        assert_eq!(s.dpi, [400, 800, 1200, 1600, 2400, 3200]);
        assert_eq!(s.extras.get("lod"), Some(&1));
        assert_eq!(s.extras.get("performance"), Some(&0), "wire 0 = performance mode on");
        assert_eq!(s.extras.get("sleep"), Some(&12));
        // unchanged settings write nothing
        assert_eq!(patch(&cfg, &table, false, &s).unwrap(), (cfg, table));
        // stage 2 -> 1600 (X = Y, so both), performance off, stage 1: only those bytes
        let mut n = s.clone();
        n.dpi[1] = 1600;
        n.active_stage = 1;
        n.extras.insert("performance".into(), 1);
        let (c, t) = patch(&cfg, &table, false, &n).unwrap();
        assert_eq!(
            hex(&req_write_cfg(&c)[..33]),
            "0B 18 1E 01 01 08 00 AA BB 01 08 01 CC 01 02 D1 D2 D3 01 E0 E1 E2 E3 E4 E5 E6 E7 E8 0C F0 01 80 03"
        );
        assert_eq!(hex(&t[6..12]), "1F 1F 00 00 FF 00");
        assert_eq!(t[..6], table[..6]);
        assert_eq!(t[12..], table[12..], "stages 3-8 (and 7-8 not shown) untouched");
        assert!(allowed(&req_write_cfg(&c)) && allowed(&req_write_dpi(&t)));
        // X != Y: only X changes, Y kept like the Hub's instant DPI
        let mut xy = table;
        xy[0..3].copy_from_slice(&encode_stage(400, 800));
        let mut m = parse(&cfg, &xy, false);
        m.dpi[0] = 1600;
        assert_eq!(patch(&cfg, &xy, false, &m).unwrap().1[0..3], encode_stage(1600, 800));
        // polling: cable -> byte 1, wireless -> byte 0 (125 Hz = 8, 500 Hz = 2)
        let mut r = s.clone();
        r.rate_idx = 1;
        assert_eq!(hex(&req_write_cfg(&patch(&cfg, &table, false, &r).unwrap().0)[3..6]), "01 08 08");
        r.rate_idx = 3;
        assert_eq!(hex(&req_write_cfg(&patch(&cfg, &table, true, &r).unwrap().0)[3..6]), "02 01 08");
        // debounce is never written
        let mut d = s.clone();
        d.debounce_ms = 4;
        assert!(patch(&cfg, &table, false, &d).is_err());
    }

    #[test]
    fn fewer_stages_and_odd_values() {
        let mut cfg = sample_cfg();
        cfg[C_COUNT] = 4;
        cfg[C_STAGE] = 3;
        cfg[C_USB_RATE] = 0x40; // unknown code
        cfg[C_RIPPLE] = 7; // not a Hub option
        let s = parse(&cfg, &default_table(), false);
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx), (4, 4, KEEP), "an unknown rate code is KEEP");
        assert_eq!(s.dpi, [400, 800, 1200, 1600, 0, 0]);
        assert!(!s.extras.contains_key("ripple"), "invalid stored value is left out, never written");
        // a stored stage 8 of 8 shows as KEEP and is not written back unless the user picks a stage
        let mut c8 = sample_cfg();
        c8[C_STAGE] = 7;
        let s8 = parse(&c8, &default_table(), false);
        assert_eq!(s8.active_stage, KEEP);
        assert_eq!(patch(&c8, &default_table(), false, &s8).unwrap().0, c8);
    }

    /// The mouse is on stage 7 or 8 (8 stages, 6 shown): read as KEEP, kept unless picked; picking 6 writes 6.
    #[test]
    fn stage_beyond_shown() {
        let table = default_table();
        for stored in [6u8, 7] {
            let mut cfg = sample_cfg();
            cfg[C_STAGE] = stored;
            let s = parse(&cfg, &table, false);
            assert_eq!((s.dpi_count, s.active_stage), (6, KEEP), "stored stage {}", stored + 1);
            // apply with KEEP and nothing changed: nothing written; check_settings takes KEEP through for_check
            assert_eq!(patch(&cfg, &table, false, &s).unwrap(), (cfg, table));
            assert!(check_settings(&CAPS, DPI_MAX, &for_check(&s), &s).is_ok());
            assert!(check_settings(&CAPS, DPI_MAX, &s, &s).is_err(), "check_settings itself rejects 0");
            // KEEP with a DPI change: the stage byte stays as stored
            let mut d = s.clone();
            d.dpi[0] = 450;
            let (c, t) = patch(&cfg, &table, false, &d).unwrap();
            assert_eq!(c[C_STAGE], stored);
            assert!(allowed(&req_write_cfg(&c)) && allowed(&req_write_dpi(&t)));
            // picking stage 6 while the mouse is on 7/8: stage 6 written, nothing else
            let mut p = s.clone();
            p.active_stage = 6;
            let (c, t) = patch(&cfg, &table, false, &p).unwrap();
            let mut want = cfg;
            want[C_STAGE] = 5;
            assert_eq!((c, t), (want, table));
            assert!(allowed(&req_write_cfg(&c)));
            assert_eq!(parse(&c, &t, false).active_stage, 6);
            // stage 7 itself cannot be picked (6 shown)
            p.active_stage = 7;
            assert!(patch(&cfg, &table, false, &p).is_err());
        }
    }

    #[test]
    fn info_and_notes() {
        // INFO payload: p7/p8 receiver, p9/p10 mouse, p13 charging, p14 %, p16 wireless
        let mut p = [0u8; 60];
        p[7] = 0x0D;
        p[8] = 1;
        p[9] = 0x12;
        p[10] = 2;
        p[13] = 1;
        p[14] = 73;
        let i = parse_info(&p, false);
        assert_eq!((i.receiver.as_str(), i.mouse.as_str(), i.wireless), ("1.0.13", "2.1.2", false));
        assert_eq!(i.battery, Battery { percent: Some(73), charging: true });
        p[16] = 1; // wireless: the Hub's flag is forced false
        assert_eq!(parse_info(&p, false).battery, Battery { percent: Some(73), charging: false });
        p[16] = 0;
        p[14] = 100;
        assert!(!parse_info(&p, false).battery.charging);
        // on the cable it charges whatever the flag says, also at 100 % (so "full" / "unplug" can fire)
        assert_eq!(parse_info(&p, true).battery, Battery { percent: Some(100), charging: true });
        p[13] = 0;
        assert!(parse_info(&p, true).battery.charging && !parse_info(&p, false).battery.charging);
        // 0 % is no reading
        p[14] = 0;
        assert_eq!(parse_info(&p, false).battery.percent, None);
        assert_eq!(parse_note(&[NOTIFY, 3, 0xC4, 0, 0, 1, 0, 0]), Some(Note::Power(Battery { percent: None, charging: true })));
        // notifications
        let n = |code: u8, a: u8, b: u8, c: u8| [NOTIFY, 3, code, a, b, c, 0, 0];
        assert_eq!(parse_note(&n(0xC1, 2, 0, 0)), Some(Note::Stage(2)));
        assert_eq!(parse_note(&n(0xC4, 55, 0, 1)), Some(Note::Power(Battery { percent: Some(55), charging: true })));
        assert_eq!(parse_note(&n(0xC4, 55, 1, 1)), Some(Note::Power(Battery { percent: Some(55), charging: false })));
        assert_eq!(parse_note(&n(0xC7, 0, 0, 0)), Some(Note::Detached));
        assert_eq!(parse_note(&n(0xC2, 1, 0, 0)), None);
        assert_eq!(parse_note(&[INFO, 0, 0, 0, 0, 0]), None);
    }

    /// Notifications into State: stage clamps to the shown stages (a bogus 255 must not overflow), detach = not responding.
    #[test]
    fn notes_into_state() {
        use std::sync::{Arc, Mutex};
        let shared = Arc::new(Mutex::new(crate::device::State::default()));
        let cx = Ctx { shared: shared.clone(), on_event: Box::new(|_, _| {}) };
        let mut d = IrisV2::default();
        // no settings read yet: a stage note is ignored
        d.notes.push(Note::Stage(1));
        d.handle_notes(&cx);
        assert!(shared.lock().unwrap().settings.is_none());
        shared.lock().unwrap().settings = Some(parse(&sample_cfg(), &default_table(), false));
        // stages 7/8 (and a bogus 255) are beyond the 6 shown: KEEP
        for (s, want) in [(0u8, 1u8), (4, 5), (6, KEEP), (7, KEEP), (255, KEEP)] {
            d.notes.push(Note::Stage(s));
            d.handle_notes(&cx);
            assert_eq!(shared.lock().unwrap().settings.as_ref().unwrap().active_stage, want, "note stage {s}");
        }
        assert!(shared.lock().unwrap().responding);
        d.notes.push(Note::Detached);
        d.handle_notes(&cx);
        assert!(!shared.lock().unwrap().responding);
    }

    /// A DPI-button note for stage 8 sets KEEP without a stage popup; a shown stage still pops up.
    #[test]
    fn stage_note_beyond_shown() {
        use std::sync::{Arc, Mutex};
        let shared = Arc::new(Mutex::new(crate::device::State::default()));
        let popups = Arc::new(Mutex::new(Vec::new()));
        let seen = popups.clone();
        let cx = Ctx {
            shared: shared.clone(),
            on_event: Box::new(move |_, e| {
                if let Event::DpiButton(n) = e {
                    seen.lock().unwrap().push(n);
                }
            }),
        };
        shared.lock().unwrap().settings = Some(parse(&sample_cfg(), &default_table(), false));
        let mut d = IrisV2::default();
        d.notes.push(Note::Stage(7));
        d.handle_notes(&cx);
        assert_eq!(shared.lock().unwrap().settings.as_ref().unwrap().active_stage, KEEP);
        assert!(popups.lock().unwrap().is_empty());
        d.notes.push(Note::Stage(2));
        d.handle_notes(&cx);
        assert_eq!(shared.lock().unwrap().settings.as_ref().unwrap().active_stage, 3);
        assert_eq!(*popups.lock().unwrap(), vec![3]);
    }

    #[test]
    fn caps_are_safe() {
        assert!(!CAPS.verified && CAPS.settings && CAPS.battery && !CAPS.buttons && !CAPS.macros && !CAPS.reset);
        assert!(CAPS.rates_hz.iter().all(|&r| r <= 1000));
        assert_eq!(CAPS.usb_ids, &[(0x363C, 0xEC05), (0x363C, 0xEC06)]);
    }

    #[test]
    fn quick_probe_timing() {
        // battery / wake-up probe: one short try; settings and the first read keep the Hub's 2 x 2 s
        assert_eq!(QUICK.0, 1);
        assert!(QUICK.1 >= Duration::from_millis(300) && QUICK.1 <= Duration::from_millis(500));
        assert_eq!(FULL, (2, Duration::from_millis(2000)));
    }

    /// An unknown polling code is KEEP: nothing selected, the stored byte kept unless a rate is picked; a pick is
    /// compared with the stored byte, so 1000 Hz over an unknown code is written.
    #[test]
    fn unknown_rate_is_keep() {
        let mut cfg = sample_cfg();
        let table = default_table();
        cfg[C_USB_RATE] = 0x40;
        let s = parse(&cfg, &table, false);
        assert_eq!(s.rate_idx, KEEP);
        assert!(check_settings(&CAPS, DPI_MAX, &for_check(&s), &s).is_ok());
        let (c, t) = patch(&cfg, &table, false, &s).unwrap();
        assert_eq!((c, t), (cfg, table), "KEEP writes nothing");
        let mut d = s.clone();
        d.dpi[0] = 1600;
        let (c, _) = patch(&cfg, &table, false, &d).unwrap();
        assert_eq!(c[C_USB_RATE], 0x40, "a DPI change keeps the unknown rate byte");
        // the config frame with that byte is refused, so neither frame goes out
        assert!(write_frames(&c, &table).is_err());
        d.rate_idx = 4;
        let (c, t) = patch(&cfg, &table, false, &d).unwrap();
        assert_eq!(c[C_USB_RATE], 1);
        assert!(write_frames(&c, &t).is_ok());
    }

    /// Both write frames are checked before either is sent: a config the whitelist refuses stops the DPI table too.
    #[test]
    fn write_frames_checked_together() {
        let cfg = sample_cfg();
        let table = default_table();
        let [dpi, c] = write_frames(&cfg, &table).unwrap();
        assert_eq!((dpi[1], c[1]), (WR_DPI, WR_CFG));
        let mut bad_cfg = cfg;
        bad_cfg[C_STAGE] = 9; // fails the Hub's sanity check
        assert!(write_frames(&bad_cfg, &table).is_err());
        let mut bad_table = table;
        bad_table[2] = 0x33; // stray ext bits
        assert!(write_frames(&cfg, &bad_table).is_err());
    }

    /// The cable charges and a reading without a percent keeps the last one (State and POWER notes).
    #[test]
    fn battery_with_state() {
        let mut st = crate::device::State { cable: true, ..Default::default() };
        st.battery = Some(Battery { percent: Some(64), charging: false });
        assert_eq!(with_state(Battery { percent: None, charging: false }, &st), Battery { percent: Some(64), charging: true });
        st.cable = false;
        assert_eq!(with_state(Battery { percent: Some(80), charging: false }, &st), Battery { percent: Some(80), charging: false });
    }

    /// A pending re-read (after an unanswered write) waits until due and backs off when not answered; apply_settings
    /// does not write on top of a stale State.
    #[test]
    fn resync_backs_off() {
        let cx = Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut d = IrisV2::default();
        d.resync = Some(Instant::now());
        d.resync_due(&cx); // no device: not answered
        assert!(d.resync.is_some_and(|t| t > Instant::now() + RESYNC_EVERY - Duration::from_secs(1)));
        assert!(cx.state().settings.is_none());
    }
}
