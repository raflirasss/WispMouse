//! Press Play mice on the Compx "flash config" protocol: SPIRIT Pro 3395 Tanjiro (3554:F57D/F5D5), IRIS
//! (3554:F59A/F53C) and AERO (3554:FB36/FB35). One driver, one `Model` per mouse.
//!
//! Protocol (docs/spiritpro-protocol.md): proven from the official Press Play Hub web drivers `spirit-pro-dsed`,
//! `iris` and `aero`, and for the Spirit Pro also from the official Windows app's HID library (HIDUsb.dll in
//! SPIRITProDSed v1.0.1.3, disassembled statically, never run). They agree byte for byte:
//! - vendor collection on usage page 0xFF02 (Spirit Pro: MI_01); 17-byte output/input report ID 8:
//!   `08 cmd 00 addrHi addrLo len data[10] ck`, ck = (0x55 - sum(bytes 0..15)) & 0xFF; replies echo cmd.
//! - settings live in a flash image; each value is stored as [v, 0x55 - v] (DPI: 3 bytes + check).
//!   A setting is changed by writing its field again (FLASH_WRITE 0x07); there is no separate save command.
//!
//! What we send is limited by `allowed()`: online/battery/version queries, flash reads inside the config image,
//! and flash writes only to the setting fields of that model. Never factory reset (0x09), pairing, DFU, VID/PID or
//! serial writes, button/macro/shortcut areas, long-range radio mode, or 8000 Hz polling.

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::{check_settings, Caps, Connect, Ctx, DpiRange, Driver, Extra, Limits, TOGGLE};
use crate::device::Event;
use crate::hid;
use crate::protocol::{Battery, Firmware, Settings};

const VID: u16 = 0x3554;
const USAGE_PAGE: u16 = 0xFF02;
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

pub const RID: u8 = 8;
pub const LEN: usize = 17;
const ONLINE: u8 = 0x03;
const BATTERY: u8 = 0x04;
const FLASH_WRITE: u8 = 0x07;
const FLASH_READ: u8 = 0x08;
/// Unsolicited status event from the mouse: byte 6 bit 0 = DPI stage changed, bit 6 = battery changed.
const STATUS: u8 = 0x0A;
const VERSION: u8 = 0x12;
const CHUNK: usize = 10;
/// (tries, ms per try): the official software's 3 x 1 s for settings and the first read; one short try for the
/// battery / wake-up probe and status follow-ups, so a silent mouse does not block the worker for ~3.4 s each time.
const FULL: (u32, u64) = (3, 1000);
const QUICK: (u32, u64) = (1, 400);
/// `rate_idx` / `active_stage` / a DPI of a stored value that cannot be shown (8000 Hz or another unknown polling
/// code, a stage beyond the count, a DPI record that does not decode): nothing selected in the window; in a request
/// it means "keep what the mouse has" (`Model::patch`), as in `compx_brands`.
const KEEP: u8 = 0;
/// Debounce that cannot be read (UI convention with the window): 255 = "unknown, keep as is"; 0 ms is a real value.
/// Shown as "? ms", sent back as is, and never written.
pub const DEB_KEEP: u8 = u8::MAX;
/// A write or read-back that was not answered leaves State older than the mouse: it is read again this often.
const RESYNC_EVERY: Duration = Duration::from_secs(10);
/// Error of apply_settings when State was stale: it has just been read again, the user checks and applies again.
const STALE: &str = "Setting di mouse baru berubah; cek lagi lalu terapkan.";

// flash addresses shared by all three models (each a [value, check] pair unless noted)
const A_RATE: usize = 0;
const A_COUNT: usize = 2;
const A_STAGE: usize = 4;
const A_LOD: usize = 10;
const A_DPI: usize = 12; // n x [lo, lo, flags, check]
const A_DEBOUNCE: usize = 169;
const A_MOTION_SYNC: usize = 171;
const A_SLEEP: usize = 173;
const A_ANGLE_SNAP: usize = 175;
const A_RIPPLE: usize = 177;
const A_PERF: usize = 181;
const A_PERF_TIME: usize = 183;
const A_SENSOR: usize = 185;
// AERO only
const A_KILL: usize = 225;
const A_WHEEL_DEBOUNCE: usize = 227;

/// Battery millivolts -> percent tables of the official software (21 points, 0..100 %).
const MV_SPIRIT_PRO: [u16; 21] =
    [3050, 3170, 3230, 3300, 3600, 3660, 3720, 3760, 3800, 3840, 3880, 3920, 3940, 3960, 3980, 4000, 4020, 4040, 4060, 4080, 4110];
const MV_IRIS: [u16; 21] =
    [3050, 3420, 3480, 3540, 3600, 3660, 3720, 3760, 3800, 3840, 3880, 3920, 3940, 3960, 3980, 4000, 4020, 4040, 4060, 4080, 4110];

/// Everything that differs between the mice of this family.
pub struct Model {
    pub caps: &'static Caps,
    pid_wired: u16,
    pid_dongle: u16,
    /// Interface number of the config collection, when the official software names it.
    mi: Option<u8>,
    /// Bytes of the config image we read (and the only area we read).
    image: usize,
    /// DPI stage slots in the image; the active count is stored at address 2 when `count_stored`.
    slots: usize,
    count_stored: bool,
    /// The Hub's factory DPI table. No longer shown for an unreadable record (that is KEEP now); kept for the
    /// tests' sample images and as a reference.
    #[cfg_attr(not(test), allow(dead_code))]
    default_dpi: [u16; 6],
    /// The Hub's default debounce (reference only: an unreadable debounce is DEB_KEEP, not this).
    #[allow(dead_code)]
    default_debounce: u8,
    /// Above this DPI the stage is stored in 100-DPI units (flags 0x11) and must be a multiple of `big_step`.
    big: Option<(u16, u16)>,
    battery_mv: &'static [u16; 21],
    /// (Settings.extras key, flash address) of `caps.extras`, all [value, check] pairs.
    extras: &'static [(&'static str, usize)],
}

const SLEEP_SPIRIT_PRO: &[(u16, &str)] = &[
    (1, "10 dtk"),
    (3, "30 dtk"),
    (6, "1 mnt"),
    (30, "5 mnt"),
    (60, "10 mnt"),
    (90, "15 mnt"),
    (120, "20 mnt"),
    (180, "30 mnt"),
    (240, "40 mnt"),
];
const PERF_TIME: &[(u16, &str)] = &[(3, "30 dtk"), (6, "1 mnt"), (12, "2 mnt"), (30, "5 mnt"), (60, "10 mnt"), (90, "15 mnt")];
const TIMES_AERO: &[(u16, &str)] =
    &[(1, "10 dtk"), (3, "30 dtk"), (6, "1 mnt"), (12, "2 mnt"), (18, "3 mnt"), (30, "5 mnt"), (60, "10 mnt"), (90, "15 mnt")];

const SENSOR_EXTRAS: &[(&str, usize)] = &[
    ("lod", A_LOD),
    ("motion_sync", A_MOTION_SYNC),
    ("angle_snap", A_ANGLE_SNAP),
    ("ripple", A_RIPPLE),
    ("sensor_mode", A_SENSOR),
    ("performance", A_PERF),
    ("performance_time", A_PERF_TIME),
    ("sleep", A_SLEEP),
];
const AERO_EXTRAS: &[(&str, usize)] = &[
    ("lod", A_LOD),
    ("motion_sync", A_MOTION_SYNC),
    ("angle_snap", A_ANGLE_SNAP),
    ("ripple", A_RIPPLE),
    ("sensor_mode", A_SENSOR),
    ("performance", A_PERF),
    ("performance_time", A_PERF_TIME),
    ("sleep", A_SLEEP),
    ("kill_mode", A_KILL),
    ("wheel_debounce", A_WHEEL_DEBOUNCE),
];

macro_rules! sensor_extras {
    ($lod:expr, $perf:expr, $sleep:expr) => {
        [
            Extra { key: "lod", label: "Lift-off distance", options: $lod },
            Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
            Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
            Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
            Extra { key: "sensor_mode", label: "Mode sensor", options: &[(0, "LP"), (1, "HP")] },
            Extra { key: "performance", label: "Mode performa tinggi", options: TOGGLE },
            Extra { key: "performance_time", label: "Durasi performa tinggi", options: $perf },
            Extra { key: "sleep", label: "Tidur setelah", options: $sleep },
        ]
    };
}

const LOD_12: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
static EXTRAS_SENSOR: [Extra; 8] = sensor_extras!(LOD_12, PERF_TIME, SLEEP_SPIRIT_PRO);
static EXTRAS_AERO: [Extra; 10] = {
    let [a, b, c, d, e, f, g, h] = sensor_extras!(&[(3, "0,7 mm"), (1, "1 mm"), (2, "2 mm")], TIMES_AERO, TIMES_AERO);
    [
        a,
        b,
        c,
        d,
        e,
        f,
        g,
        h,
        Extra { key: "kill_mode", label: "Kill mode", options: TOGGLE },
        Extra {
            key: "wheel_debounce",
            label: "Debounce scroll",
            options: &[
                (10, "10 ms"),
                (20, "20 ms"),
                (30, "30 ms"),
                (40, "40 ms"),
                (50, "50 ms"),
                (60, "60 ms"),
                (70, "70 ms"),
                (80, "80 ms"),
                (90, "90 ms"),
                (100, "100 ms"),
            ],
        },
    ]
};

const fn caps(
    id: &'static str,
    name: &'static str,
    dpi: (u16, u16, u16),
    rates_hz: &'static [u16],
    debounce_max: u8,
    extras: &'static [Extra],
    official: Option<(&'static str, &'static str, &'static str)>,
    usb_ids: &'static [(u16, u16)],
) -> Caps {
    Caps {
        id,
        name,
        models: &[],
        verified: false,
        settings: true,
        dpi_min: dpi.0,
        dpi_max: dpi.1,
        dpi_step: dpi.2,
        rates_hz,
        debounce_max,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 6,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        official_app: match official {
            Some((app, _, _)) => Some(app),
            None => None,
        },
        official_msg: match official {
            Some((_, msg, _)) => msg,
            None => "App resmi mouse sedang terbuka",
        },
        official_exe: match official {
            Some((_, _, exe)) => Some(exe),
            None => None,
        },
        usb_ids,
    }
}

pub static CAPS_SPIRIT_PRO: Caps = Caps {
    models: &["Spirit Pro 3395 Tanjiro"],
    // one step (50) over the whole range: never stored in 100-DPI units; 6 slots, always all active
    max_stages: 6,
    // the official app has 2000-8000 Hz buttons for 4K/8K receivers; the stock dongle and the Hub stop at 1000
    ..caps(
        "spirit-pro",
        "Spirit Pro",
        (50, 26000, 50),
        &[125, 250, 500, 1000],
        15,
        &EXTRAS_SENSOR,
        Some(("SPIRIT Pro", "App SPIRIT Pro resmi sedang terbuka", "SPIRITProDSed.exe")),
        &[(VID, 0xF57D), (VID, 0xF5D5)],
    )
};
pub static CAPS_IRIS: Caps = Caps {
    models: &["IRIS"],
    // above 4000 stored in 100-DPI units and only on 200 steps (`Model::big`)
    dpi_ranges: &[DpiRange { min: 100, max: 4000, step: 100 }, DpiRange { min: 4200, max: 32000, step: 200 }],
    max_stages: 5,
    ..caps("iris", "IRIS", (100, 32000, 100), &[125, 250, 500, 1000], 20, &EXTRAS_SENSOR, None, &[(VID, 0xF59A), (VID, 0xF53C)])
};
pub static CAPS_AERO: Caps = Caps {
    models: &["AERO"],
    // above 30000 stored in 100-DPI units (`Model::big`)
    dpi_ranges: &[DpiRange { min: 50, max: 30000, step: 50 }, DpiRange { min: 30100, max: 40000, step: 100 }],
    max_stages: 6,
    // 8000 Hz is offered by the Hub but never sent from Wispmouse
    ..caps(
        "aero",
        "AERO",
        (50, 40000, 50),
        &[125, 250, 500, 1000, 2000, 4000],
        30,
        &EXTRAS_AERO,
        None,
        &[(VID, 0xFB36), (VID, 0xFB35)],
    )
};

pub static SPIRIT_PRO: Model = Model {
    caps: &CAPS_SPIRIT_PRO,
    pid_wired: 0xF57D,
    pid_dongle: 0xF5D5,
    mi: Some(1),
    image: 192,
    slots: 6,
    count_stored: false,
    default_dpi: [400, 800, 1600, 3200, 6400, 26000],
    default_debounce: 10,
    big: None,
    battery_mv: &MV_SPIRIT_PRO,
    extras: SENSOR_EXTRAS,
};
pub static IRIS: Model = Model {
    caps: &CAPS_IRIS,
    pid_wired: 0xF59A,
    pid_dongle: 0xF53C,
    mi: None,
    image: 192,
    slots: 5,
    count_stored: true,
    default_dpi: [400, 800, 1600, 3200, 6400, 0],
    default_debounce: 8,
    big: Some((4000, 200)),
    battery_mv: &MV_IRIS,
    extras: SENSOR_EXTRAS,
};
pub static AERO: Model = Model {
    caps: &CAPS_AERO,
    pid_wired: 0xFB36,
    pid_dongle: 0xFB35,
    mi: None,
    image: 256,
    slots: 6,
    count_stored: true,
    default_dpi: [400, 800, 1600, 3200, 6400, 26000],
    default_debounce: 0,
    big: Some((30000, 100)),
    battery_mv: &MV_SPIRIT_PRO,
    extras: AERO_EXTRAS,
};

// ---------- frames ----------

fn check(b: &[u8]) -> u8 {
    0x55u8.wrapping_sub(b.iter().fold(0u8, |a, x| a.wrapping_add(*x)))
}

fn frame(cmd: u8, addr: u16, len: u8, data: &[u8]) -> [u8; LEN] {
    let mut f = [0u8; LEN];
    f[0] = RID;
    f[1] = cmd;
    f[3] = (addr >> 8) as u8;
    f[4] = addr as u8;
    f[5] = len;
    f[6..6 + data.len()].copy_from_slice(data);
    f[16] = check(&f[..16]);
    f
}

/// Online query, all zero as the official Windows app sends it (the Hub sets byte 5 bit 7 on the Spirit Pro dongle;
/// HIDUsb.dll never does, so we keep the plainer frame).
pub fn req_online() -> [u8; LEN] {
    frame(ONLINE, 0, 0, &[])
}
pub fn req_battery() -> [u8; LEN] {
    frame(BATTERY, 0, 0, &[])
}
pub fn req_version() -> [u8; LEN] {
    frame(VERSION, 0, 0, &[])
}
pub fn req_read(addr: usize, len: usize) -> [u8; LEN] {
    frame(FLASH_READ, addr as u16, len as u8, &[])
}
pub fn req_write(addr: usize, data: &[u8]) -> [u8; LEN] {
    frame(FLASH_WRITE, addr as u16, data.len() as u8, data)
}

impl Model {
    /// (address, length) of every field we may write: value + check, so the mouse never holds half a field.
    fn fields(&self) -> Vec<(usize, usize)> {
        let mut f: Vec<(usize, usize)> = [A_RATE, A_STAGE, A_DEBOUNCE].iter().map(|&a| (a, 2)).collect();
        f.extend(self.extras.iter().map(|&(_, a)| (a, 2)));
        f.extend((0..self.slots).map(|n| (A_DPI + 4 * n, 4)));
        f.sort();
        f
    }

    fn writable(&self, a: usize) -> bool {
        self.fields().iter().any(|&(s, n)| (s..s + n).contains(&a))
    }

    /// The only frames this driver sends to this model.
    pub fn allowed(&self, f: &[u8; LEN]) -> bool {
        if f[0] != RID || f[2] != 0 || f[16] != check(&f[..16]) {
            return false;
        }
        let addr = (f[3] as usize) << 8 | f[4] as usize;
        let len = f[5] as usize;
        let zero = |r: std::ops::Range<usize>| f[r].iter().all(|&b| b == 0);
        match f[1] {
            ONLINE | BATTERY | VERSION => addr == 0 && len == 0 && zero(6..16),
            FLASH_READ => (1..=CHUNK).contains(&len) && addr + len <= self.image && zero(6..16),
            FLASH_WRITE => {
                (1..=CHUNK).contains(&len)
                    && (addr..addr + len).all(|a| self.writable(a))
                    && zero(6 + len..16)
                    // the polling byte only ever gets a rate this model offers (never 8000 Hz, code 64)
                    && (addr != A_RATE || self.rate_idx(f[6]).is_some())
            }
            _ => false,
        }
    }

    fn dpi_ok(&self, dpi: u16) -> bool {
        let c = self.caps;
        let step = match self.big {
            Some((above, step)) if dpi > above => step,
            _ => c.dpi_step,
        };
        (c.dpi_min..=c.dpi_max).contains(&dpi) && dpi % step == 0
    }

    pub fn encode_dpi(&self, dpi: u16) -> [u8; 4] {
        let big = self.big.is_some_and(|(above, _)| dpi > above);
        let code = dpi / if big { 100 } else { 50 } - 1;
        let lo = code as u8;
        let hi = ((code >> 8) & 3) as u8;
        let b2 = if big { 0x11 } else { 0 } | hi << 6 | hi << 2;
        [lo, lo, b2, check(&[lo, lo, b2])]
    }

    fn decode_dpi(&self, r: &[u8]) -> Option<u16> {
        if r[3] != check(&r[..3]) || r[2] & 0x22 != 0 {
            return None;
        }
        let unit = match r[2] & 0x11 {
            0 => 50,
            0x11 if self.big.is_some() => 100,
            _ => return None,
        };
        let code = r[0] as u32 | (((r[2] >> 2) & 3) as u32) << 8;
        let dpi = u16::try_from((code + 1) * unit).ok()?;
        (self.caps.dpi_min..=self.caps.dpi_max).contains(&dpi).then_some(dpi)
    }

    fn extra_valid(&self, key: &str, v: u8) -> bool {
        self.caps.extras.iter().find(|x| x.key == key).is_some_and(|x| x.options.iter().any(|(w, _)| *w == v as u16))
    }

    fn rate_idx(&self, code: u8) -> Option<u8> {
        let hz = match code {
            1 | 2 | 4 | 8 => 1000 / code as u16,
            16 | 32 => code as u16 * 125,
            _ => return None,
        };
        self.caps.rates_hz.iter().position(|&r| r == hz).map(|i| i as u8 + 1)
    }

    fn rate_code(&self, idx: u8) -> u8 {
        let hz = self.caps.rates_hz[idx as usize - 1];
        if hz <= 1000 {
            (1000 / hz) as u8
        } else {
            (hz / 125) as u8
        }
    }

    /// Settings shown in the window from the config image. Extras with an invalid stored value are left out, so
    /// nothing is selected and nothing is written for them. A polling (8000 Hz, unknown code), stage or DPI record
    /// that cannot be shown is `KEEP` (0): nothing selected, kept as read unless a value is picked (the Hub would
    /// show its defaults there, e.g. 1000 Hz for an AERO at 8000 Hz, which then reads as a no-op pick). An
    /// unreadable debounce is `DEB_KEEP` (255; 0 ms is a real value on the AERO), only written when a value is picked.
    pub fn parse(&self, img: &[u8]) -> Settings {
        let slots = self.slots as u8;
        let dpi_count = if self.count_stored { pair(img, A_COUNT).filter(|c| (1..=slots).contains(c)).unwrap_or(slots) } else { slots };
        let mut dpi = [0u16; 6];
        for (n, d) in dpi.iter_mut().enumerate().take(self.slots) {
            let a = A_DPI + 4 * n;
            *d = self.decode_dpi(&img[a..a + 4]).unwrap_or(KEEP as u16);
        }
        let extras = self
            .extras
            .iter()
            .filter_map(|&(k, a)| pair(img, a).filter(|&v| self.extra_valid(k, v)).map(|v| (k.to_string(), v as u16)))
            .collect();
        Settings {
            rate_idx: pair(img, A_RATE).and_then(|c| self.rate_idx(c)).unwrap_or(KEEP),
            dpi_count,
            active_stage: pair(img, A_STAGE).filter(|&s| s < dpi_count).map_or(KEEP, |s| s + 1),
            dpi,
            scroll_reversed: false,
            debounce_ms: pair(img, A_DEBOUNCE).filter(|&v| v <= self.caps.debounce_max).unwrap_or(DEB_KEEP),
            extras,
        }
    }

    /// `img` with `new` written in: only fields that differ from what `img` shows are touched. `KEEP` (0) in the
    /// polling, the stage or a DPI keeps the stored value; polling and stage picks are compared with the STORED
    /// value (which may be one that cannot be shown). The polling rate is stored on the dongle only (the official
    /// software leaves it alone over the cable, fixed at 1000 Hz): over the cable it is always kept, so a preset or
    /// a saved setting still applies its other fields there.
    pub fn patch(&self, img: &[u8], new: &Settings, dongle: bool) -> Result<Vec<u8>, String> {
        let cur = self.parse(img);
        let mut out = img.to_vec();
        if new.rate_idx != KEEP && dongle {
            if self.caps.rates_hz.get(new.rate_idx as usize - 1).is_none() {
                return Err("polling rate tidak valid".into());
            }
            let code = self.rate_code(new.rate_idx);
            if pair(img, A_RATE) != Some(code) {
                put_pair(&mut out, A_RATE, code);
            }
        }
        if new.active_stage != KEEP {
            if !(1..=cur.dpi_count).contains(&new.active_stage) {
                return Err(format!("stage aktif harus 1..{}", cur.dpi_count));
            }
            if pair(img, A_STAGE) != Some(new.active_stage - 1) {
                put_pair(&mut out, A_STAGE, new.active_stage - 1);
            }
        }
        for n in 0..self.slots {
            if new.dpi[n] != KEEP as u16 && new.dpi[n] != cur.dpi[n] {
                if !self.dpi_ok(new.dpi[n]) {
                    let (above, step) = self.big.unwrap_or((0, 0));
                    return Err(format!("DPI {} tidak didukung: di atas {above} harus kelipatan {step}", new.dpi[n]));
                }
                let a = A_DPI + 4 * n;
                out[a..a + 4].copy_from_slice(&self.encode_dpi(new.dpi[n]));
            }
        }
        if new.debounce_ms != cur.debounce_ms && new.debounce_ms != DEB_KEEP {
            put_pair(&mut out, A_DEBOUNCE, new.debounce_ms);
        }
        for &(k, a) in self.extras {
            if let Some(&v) = new.extras.get(k) {
                if cur.extras.get(k) != Some(&v) {
                    put_pair(&mut out, a, v as u8);
                }
            }
        }
        Ok(out)
    }

    /// The changed fields as (address, new bytes), one write each, like the official ProtocolDataUpdate.
    pub fn diff(&self, old: &[u8], new: &[u8]) -> Vec<(usize, Vec<u8>)> {
        self.fields()
            .into_iter()
            .filter(|&(a, n)| old[a..a + n] != new[a..a + n])
            .map(|(a, n)| (a, new[a..a + n].to_vec()))
            .collect()
    }

    /// What this mouse takes now beyond its caps: over the cable the polling rate is never written (`patch` keeps
    /// it), so the only rate offered is the one the image shows, or none when it cannot be shown (KEEP). Through the
    /// dongle: the caps.
    pub fn limits(&self, set: &Settings, dongle: bool) -> Option<Limits> {
        if dongle {
            return None;
        }
        let shown = (set.rate_idx as usize).checked_sub(1).and_then(|i| self.caps.rates_hz.get(i));
        Some(Limits { rates_hz: Some(shown.into_iter().copied().collect()), ..Limits::default() })
    }

    fn battery_from_mv(&self, mv: u16) -> u8 {
        let t = self.battery_mv;
        if mv <= t[0] {
            return 0;
        }
        match t.iter().position(|&x| mv <= x) {
            None => 100,
            Some(i) => {
                let (lo, hi) = (t[i - 1] as f32, t[i] as f32);
                let x = (i - 1) as f32 + (mv as f32 - lo) / (hi - lo);
                (x / (t.len() - 1) as f32 * 100.0).round() as u8
            }
        }
    }

    /// Battery reply: [6] percent (0..100, else from the millivolts in [8..9], big-endian), [7] bit 0 charging.
    /// No percent and 0 mV is no reading at all (not an empty battery): percent None.
    pub fn parse_battery(&self, r: &[u8]) -> Battery {
        let mv = (r[8] as u16) << 8 | r[9] as u16;
        let percent = if r[6] <= 100 { Some(r[6]) } else { (mv != 0).then(|| self.battery_from_mv(mv)) };
        Battery { percent, charging: r[7] & 1 == 1 }
    }
}

/// `new` for `check_settings`, which wants a polling, a stage and DPIs: a `KEEP` (0) field keeps the stored value,
/// so a valid value stands in for it, only for the check (`Model::patch` validates what it writes).
fn for_check(new: &Settings, c: &Caps) -> Settings {
    let mut s = new.clone();
    if s.rate_idx == KEEP {
        s.rate_idx = 1;
    }
    if s.active_stage == KEEP {
        s.active_stage = 1;
    }
    for d in s.dpi.iter_mut().take(s.dpi_count as usize) {
        if *d == KEEP as u16 {
            *d = c.dpi_min;
        }
    }
    s
}

/// The stage read after a status event differs from the one State shows (only then the stage popup is shown;
/// a battery / other event re-reads an unchanged stage).
fn stage_moved(cur: Option<&Settings>, stage: u8) -> bool {
    cur.is_none_or(|s| s.active_stage != stage)
}

/// Why a plugged-in id gave no config collection, for `State.error` (no other driver claims these ids; the Aria E
/// dongle shares F5D5 but no driver supports it, so the note is right for it too).
fn connect_note(found: bool) -> Option<String> {
    (!found).then(|| super::compx_brands::NO_CONFIG.to_string())
}

fn pair(img: &[u8], a: usize) -> Option<u8> {
    (img[a + 1] == check(&img[a..a + 1])).then_some(img[a])
}

fn put_pair(img: &mut [u8], a: usize, v: u8) {
    img[a] = v;
    img[a + 1] = check(&[v]);
}

/// A valid reply to `cmd`.
fn is_reply(r: &[u8], cmd: u8) -> bool {
    r.len() >= LEN && r[0] == RID && r[1] == cmd && r[16] == check(&r[..16])
}

// ---------- driver ----------

pub struct Compx {
    model: &'static Model,
    dev: Option<hid::Device>,
    dongle: bool,
    /// (dongle present, cable present) when opened.
    present: (bool, bool),
    /// Bits of status events (08 0A, byte 6) seen and not handled yet: bit 0 DPI stage, bit 6 battery.
    status: u8,
    /// A write or read-back was not answered: State may be older than the mouse; read it again from then on.
    resync: Option<Instant>,
}

impl Compx {
    pub fn new(model: &'static Model) -> Self {
        Compx { model, dev: None, dongle: false, present: (false, false), status: 0, resync: None }
    }

    fn scan(&self) -> (bool, bool) {
        (hid::present(VID, self.model.pid_dongle), hid::present(VID, self.model.pid_wired))
    }

    /// Sends one whitelisted frame and waits for its reply (3 tries, 1 s each, like the official software).
    fn xfer(&mut self, f: &[u8; LEN]) -> Result<[u8; LEN], String> {
        self.xfer_with(f, FULL)
    }

    /// `xfer` with `(tries, ms)` per try.
    fn xfer_with(&mut self, f: &[u8; LEN], (tries, ms): (u32, u64)) -> Result<[u8; LEN], String> {
        if !self.model.allowed(f) {
            return Err(format!("frame {f:02X?} tidak ada di whitelist {}", self.model.caps.name));
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; 65];
        // drop what is already queued (status bits kept): a reply that came after a short try gave up must not
        // answer this request (replies only echo cmd, so a late stage read would look like any flash read)
        for _ in 0..64 {
            let n = dev.read_timeout(&mut buf, 0)?;
            if n == 0 {
                break;
            }
            if is_reply(&buf[..n], STATUS) {
                self.status |= buf[6];
            }
        }
        for attempt in 0..tries {
            if attempt > 0 {
                sleep(Duration::from_millis(120));
            }
            sleep(Duration::from_millis(8));
            dev.write_report(RID, &f[1..])?;
            let end = Instant::now() + Duration::from_millis(ms);
            while let Some(left) = end.checked_duration_since(Instant::now()) {
                let n = dev.read_timeout(&mut buf, left.as_millis() as i32)?;
                if n == 0 {
                    break;
                }
                let r = &buf[..n];
                if is_reply(r, f[1]) {
                    let mut out = [0u8; LEN];
                    out.copy_from_slice(&r[..LEN]);
                    return Ok(out);
                }
                if is_reply(r, STATUS) {
                    self.status |= r[6];
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn read_image(&mut self) -> Result<Vec<u8>, String> {
        self.read_image_with(FULL)
    }

    fn read_image_with(&mut self, t: (u32, u64)) -> Result<Vec<u8>, String> {
        let size = self.model.image;
        let mut img = vec![0u8; size];
        for a in (0..size).step_by(CHUNK) {
            let len = CHUNK.min(size - a);
            let r = self.xfer_with(&req_read(a, len), t)?;
            img[a..a + len].copy_from_slice(&r[6..6 + len]);
        }
        Ok(img)
    }

    /// The mouse behind the dongle answers (not asleep / out of range). Over the cable it always does.
    fn online(&mut self, t: (u32, u64)) -> bool {
        self.xfer_with(&req_online(), t).is_ok_and(|r| r[6] > 0)
    }

    /// Battery with `t` tries; through the dongle only after the mouse is online, as the Hub does.
    fn battery(&mut self, cx: &Ctx, t: (u32, u64)) -> Option<Battery> {
        if self.dongle && !self.online(t) {
            return None;
        }
        let r = self.xfer_with(&req_battery(), t).ok()?;
        let mut b = self.model.parse_battery(&r);
        let st = cx.state();
        b.charging |= st.cable;
        // no percent in this reply: the last known one stays
        if b.percent.is_none() {
            b.percent = st.battery.and_then(|x| x.percent);
        }
        Some(b)
    }

    /// The changed fields, one write each. A write that is not answered may leave the fields before it written
    /// while State still shows the old ones: a re-read is made pending, so the next apply_settings reads the mouse
    /// into State first instead of writing on top of it, and pump reads it again (as `fantech::write_fields`).
    fn write_fields(&mut self, fields: Vec<(usize, Vec<u8>)>) -> Result<(), String> {
        for (addr, bytes) in fields {
            if let Err(e) = self.xfer(&req_write(addr, &bytes)) {
                self.resync = Some(Instant::now());
                return Err(format!("tulis setting gagal: {e}"));
            }
            sleep(Duration::from_millis(40));
        }
        Ok(())
    }

    /// State from a fresh image (with its polling limits over the cable).
    fn set_settings(&mut self, cx: &Ctx, img: &[u8]) {
        let set = self.model.parse(img);
        let limits = self.model.limits(&set, self.dongle);
        cx.update(|s| {
            s.limits = limits;
            s.settings = Some(set);
            s.responding = true;
        });
        self.resync = None;
    }

    /// A pending re-read (an unanswered write / read-back) when it is due: short tries, then again after
    /// RESYNC_EVERY.
    fn resync_due(&mut self, cx: &Ctx) {
        if !self.resync.is_some_and(|t| Instant::now() >= t) {
            return;
        }
        match self.read_image_with(QUICK) {
            Ok(img) => self.set_settings(cx, &img),
            Err(_) => self.resync = Some(Instant::now() + RESYNC_EVERY),
        }
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }

    fn read_stage(&mut self, cx: &Ctx) {
        let Ok(r) = self.xfer_with(&req_read(A_STAGE, 2), QUICK) else { return };
        let count = cx.state().settings.map_or(self.model.slots as u8, |s| s.dpi_count);
        let Some(s) = pair(&r[6..8], 0).filter(|&s| s < count) else { return };
        let stage = s + 1;
        // any status event re-reads the stage (like the Hub); only a stage that moved shows the stage popup
        if !stage_moved(cx.state().settings.as_ref(), stage) {
            cx.update(|st| st.responding = true);
            return;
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
}

impl Driver for Compx {
    fn caps(&self) -> &'static Caps {
        self.model.caps
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let (dongle, cable) = self.scan();
        if !dongle && !cable {
            return Connect::Absent;
        }
        // cable first: it reaches the mouse directly even while the dongle is plugged in
        let mut last_err = None;
        for (pid, is_dongle) in [(self.model.pid_wired, false), (self.model.pid_dongle, true)] {
            let Some(path) = hid::find_collection(VID, pid, self.model.mi, USAGE_PAGE, None) else { continue };
            match hid::Device::open(&path) {
                Ok(d) => {
                    self.dev = Some(d);
                    self.dongle = is_dongle;
                    self.present = (dongle, cable);
                    self.status = 0;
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
                // the id is plugged in but its config collection is not there: say so instead of a silent absence
                if let Some(note) = connect_note(false) {
                    cx.update(|s| s.error = Some(note));
                }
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
        self.present != self.scan()
    }

    fn read_all(&mut self, cx: &Ctx) {
        if self.dongle && !self.online(FULL) {
            cx.update(|s| s.responding = false);
            return;
        }
        let version = self.xfer(&req_version()).ok().map(|r| (r[6] as u16) << 8 | r[7] as u16);
        let bat = self.battery(cx, FULL);
        let img = match self.read_image() {
            Ok(i) => i,
            Err(e) => {
                cx.update(|s| {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                });
                return;
            }
        };
        let set = self.model.parse(&img);
        let limits = self.model.limits(&set, self.dongle);
        let caps = self.model.caps;
        self.resync = None;
        cx.update(|s| {
            s.limits = limits;
            if let Some(v) = version {
                s.firmware = Some(Firmware {
                    name: format!("{} v{:X}.{:02X}", caps.name, v >> 8, v & 0xFF),
                    receiver: String::new(),
                    mouse: format!("{v:04X}"),
                    model: caps.models[0].into(),
                    max_dpi: caps.dpi_max,
                });
            }
            if bat.is_some() {
                s.battery = bat;
            }
            s.settings = Some(set);
            s.responding = true;
            s.error = None;
        });
    }

    /// Battery / wake-up tick: one short try (an offline mouse on the dongle gives None).
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        self.battery(cx, QUICK)
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
        loop {
            let Some(dev) = self.dev.as_mut() else { return };
            match dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(n) if is_reply(&buf[..n], STATUS) => self.status |= buf[6],
                Ok(_) => {}
                Err(e) => return self.drop_device(cx, format!("koneksi terputus: {e}")),
            }
        }
        let status = std::mem::take(&mut self.status);
        // the Hub re-reads the stage on any status event; the official app looks at the bits
        if status != 0 && status & 0x41 != 0x40 {
            self.read_stage(cx);
        }
        if status & 0x40 != 0 {
            if let Some(b) = self.read_battery(cx) {
                cx.update(|s| s.battery = Some(b));
            }
        }
        self.resync_due(cx);
    }

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let m = self.model;
        // always start from what the mouse holds now
        let img = self.read_image().map_err(|e| format!("baca setting gagal: {e}"))?;
        // `new` was built from State: after an unanswered write it may be older than the mouse, so nothing is
        // written on top of it; State is set from this read and the user applies again
        if self.resync.is_some() {
            self.set_settings(cx, &img);
            return Err(STALE.into());
        }
        let cur = m.parse(&img);
        check_settings(m.caps, m.caps.dpi_max, &for_check(&new, m.caps), &cur)?;
        let want = m.patch(&img, &new, self.dongle)?;
        self.write_fields(m.diff(&img, &want))?;
        let after = self.read_image().map_err(|e| {
            self.resync = Some(Instant::now());
            format!("read-back gagal: {e}")
        })?;
        let ok = after == want;
        self.set_settings(cx, &after);
        cx.update(|s| s.error = None);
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

    /// Frames byte for byte as the official software builds them (Hub examples, recomputed against HIDUsb.dll).
    #[test]
    fn frames_match_official() {
        let m = &SPIRIT_PRO;
        assert_eq!(hex(&req_online()), "08 03 00 00 00 00 00 00 00 00 00 00 00 00 00 00 4A");
        assert_eq!(hex(&req_battery()), "08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49");
        assert_eq!(hex(&req_version()), "08 12 00 00 00 00 00 00 00 00 00 00 00 00 00 00 3B");
        assert_eq!(hex(&req_read(0, 10)), "08 08 00 00 00 0A 00 00 00 00 00 00 00 00 00 00 3B");
        assert_eq!(hex(&req_read(4, 2)), "08 08 00 00 04 02 00 00 00 00 00 00 00 00 00 00 3F");
        // DPI stage 1 = 800, stage 2 = 800, polling 1000 Hz
        assert_eq!(hex(&req_write(12, &m.encode_dpi(800))), "08 07 00 00 0C 04 0F 0F 00 37 00 00 00 00 00 00 E1");
        assert_eq!(hex(&req_write(16, &m.encode_dpi(800))), "08 07 00 00 10 04 0F 0F 00 37 00 00 00 00 00 00 DD");
        assert_eq!(hex(&req_write(0, &[1, 0x54])), "08 07 00 00 00 02 01 54 00 00 00 00 00 00 00 00 EF");
    }

    /// DPI records from the Hub drivers' own examples.
    #[test]
    fn dpi_encoding() {
        let cases: &[(&Model, u16, [u8; 4])] = &[
            (&SPIRIT_PRO, 50, [0x00, 0x00, 0x00, 0x55]),
            (&SPIRIT_PRO, 400, [0x07, 0x07, 0x00, 0x47]),
            (&SPIRIT_PRO, 12800, [0xFF, 0xFF, 0x00, 0x57]),
            (&SPIRIT_PRO, 12850, [0x00, 0x00, 0x44, 0x11]),
            (&SPIRIT_PRO, 26000, [0x07, 0x07, 0x88, 0xBF]),
            (&IRIS, 100, [0x01, 0x01, 0x00, 0x53]),
            (&IRIS, 4000, [0x4F, 0x4F, 0x00, 0xB7]),
            (&IRIS, 4200, [0x29, 0x29, 0x11, 0xF2]),
            (&IRIS, 6400, [0x3F, 0x3F, 0x11, 0xC6]),
            (&IRIS, 12800, [0x7F, 0x7F, 0x11, 0x46]),
            (&IRIS, 26000, [0x03, 0x03, 0x55, 0xFA]),
            (&IRIS, 32000, [0x3F, 0x3F, 0x55, 0x82]),
            (&AERO, 26000, [0x07, 0x07, 0x88, 0xBF]),
            (&AERO, 30000, [0x57, 0x57, 0x88, 0x1F]),
            (&AERO, 30100, [0x2C, 0x2C, 0x55, 0xA8]),
        ];
        for &(m, dpi, bytes) in cases {
            assert_eq!(m.encode_dpi(dpi), bytes, "{} {dpi}", m.caps.id);
            assert_eq!(m.decode_dpi(&bytes), Some(dpi), "{} {dpi}", m.caps.id);
        }
        assert!(!IRIS.dpi_ok(4300) && IRIS.dpi_ok(4400) && !AERO.dpi_ok(30150));
    }

    #[test]
    fn whitelist() {
        for m in [&SPIRIT_PRO, &IRIS, &AERO] {
            // never: factory reset, pairing, DFU, VID/PID, config/profile commands, handshake, long range
            for cmd in [0x00, 0x01, 0x02, 0x05, 0x09, 0x0B, 0x0C, 0x0D, 0x0E, 0x0F, 0x11, 0x14, 0x16, 0x1A, 0x1F, 0xF0] {
                assert!(!m.allowed(&frame(cmd, 0, 0, &[])), "{} cmd {cmd:02X}", m.caps.id);
            }
            // no unknown bytes (count, 6, 8, 179), no button area, no 8000 Hz byte through a non-rate field
            for bad in [req_write(2, &[6, 0x4F]), req_write(96, &[1, 1, 0, 0x53]), req_write(179, &[0, 0x55]), req_write(256, &[0])] {
                assert!(!m.allowed(&bad), "{}", m.caps.id);
            }
            assert!(!m.allowed(&req_read(m.image - 2, 4)));
            let mut bad = req_battery();
            bad[16] ^= 1;
            assert!(!m.allowed(&bad));
            assert!(m.allowed(&req_write(169, &[8, 0x4D])));
        }
        assert!(!SPIRIT_PRO.allowed(&frame(ONLINE, 0, 0x80, &[])), "online with flags is not sent");
        // AERO's kill mode / wheel debounce are its own
        assert!(AERO.allowed(&req_write(225, &[1, 0x54])) && !SPIRIT_PRO.allowed(&req_write(225, &[1, 0x54])));
        // 5 DPI slots on the IRIS: no 6th
        assert!(!IRIS.allowed(&req_write(32, &[7, 7, 0, 0x47])) && SPIRIT_PRO.allowed(&req_write(32, &[7, 7, 0, 0x47])));
    }

    fn image(m: &Model) -> Vec<u8> {
        let mut img = vec![0xFFu8; m.image];
        put_pair(&mut img, A_RATE, 1);
        put_pair(&mut img, A_COUNT, m.slots as u8);
        put_pair(&mut img, A_STAGE, 2);
        put_pair(&mut img, A_LOD, 1);
        for n in 0..m.slots {
            img[A_DPI + 4 * n..A_DPI + 4 * n + 4].copy_from_slice(&m.encode_dpi(m.default_dpi[n]));
        }
        put_pair(&mut img, A_DEBOUNCE, 8);
        put_pair(&mut img, A_MOTION_SYNC, 1);
        put_pair(&mut img, A_SLEEP, 6);
        img
    }

    #[test]
    fn read_modify_write() {
        let m = &SPIRIT_PRO;
        let img = image(m);
        let s = m.parse(&img);
        assert_eq!((s.rate_idx, s.active_stage, s.dpi, s.debounce_ms), (4, 3, m.default_dpi, 8));
        assert_eq!(s.extras.get("lod"), Some(&1));
        assert_eq!(s.extras.get("sleep"), Some(&6));
        assert!(!s.extras.contains_key("ripple"), "invalid stored value is left out");
        // unchanged settings write nothing
        assert!(m.diff(&img, &m.patch(&img, &s, true).unwrap()).is_empty());
        // stage 2 -> 1600 and LOD 2 mm: exactly those fields
        let mut n = s.clone();
        n.dpi[1] = 1600;
        n.extras.insert("lod".into(), 2);
        let runs = m.diff(&img, &m.patch(&img, &n, true).unwrap());
        assert_eq!(runs, vec![(10, vec![2, 0x53]), (16, vec![0x1F, 0x1F, 0x00, 0x17])]);
        for (a, b) in &runs {
            assert!(m.allowed(&req_write(*a, b)));
        }
        // polling only through the dongle; over the cable it is kept (a preset's other fields still apply)
        let mut r = s.clone();
        r.rate_idx = 2;
        assert!(m.diff(&img, &m.patch(&img, &r, false).unwrap()).is_empty());
        r.dpi[1] = 1600;
        assert_eq!(m.diff(&img, &m.patch(&img, &r, false).unwrap()), vec![(16, vec![0x1F, 0x1F, 0x00, 0x17])]);
        r.dpi[1] = s.dpi[1];
        assert_eq!(m.diff(&img, &m.patch(&img, &r, true).unwrap()), vec![(0, vec![4, 0x51])]);
    }

    #[test]
    fn other_models() {
        // IRIS: 5 stages, count from the image
        let img = image(&IRIS);
        let s = IRIS.parse(&img);
        assert_eq!((s.dpi_count, s.dpi[4], s.dpi[5]), (5, 6400, 0));
        // AERO: 2000/4000 Hz exist (codes 16/32), 8000 never
        let a = image(&AERO);
        let mut s = AERO.parse(&a);
        s.rate_idx = 6;
        assert_eq!(AERO.diff(&a, &AERO.patch(&a, &s, true).unwrap()), vec![(0, vec![32, 0x35])]);
        assert!(!CAPS_AERO.rates_hz.contains(&8000));
        let mut eight = a.clone();
        put_pair(&mut eight, A_RATE, 64);
        // 8000 Hz is KEEP (not a 1000 Hz stand-in): nothing selected, the byte stays unless a rate is picked
        let e = AERO.parse(&eight);
        assert_eq!(e.rate_idx, KEEP, "8000 Hz is not shown as 1000");
        assert!(check_settings(AERO.caps, AERO.caps.dpi_max, &for_check(&e, AERO.caps), &e).is_ok());
        assert!(AERO.diff(&eight, &AERO.patch(&eight, &e, true).unwrap()).is_empty());
        let mut d = e.clone();
        d.dpi[0] = 1600;
        let runs = AERO.diff(&eight, &AERO.patch(&eight, &d, true).unwrap());
        assert!(runs.iter().all(|(a, _)| *a != A_RATE), "a DPI change keeps 8000 Hz as stored");
        // picking 1000 Hz over a stored 8000 Hz is a real change (was a silent no-op)
        d.rate_idx = 4;
        assert!(AERO.diff(&eight, &AERO.patch(&eight, &d, true).unwrap()).contains(&(A_RATE, vec![1, 0x54])));
        // the whitelist never lets 8000 Hz (or any unknown code) into the polling byte
        assert!(!AERO.allowed(&req_write(A_RATE, &[64, check(&[64])])));
        assert!(!SPIRIT_PRO.allowed(&req_write(A_RATE, &[16, check(&[16])])), "2000 Hz is AERO only");
        assert!(AERO.allowed(&req_write(A_RATE, &[32, check(&[32])])));
    }

    /// A stage or DPI record that cannot be shown is KEEP (no fake default), kept unless picked.
    #[test]
    fn unreadable_debounce_is_deb_keep() {
        let m = &SPIRIT_PRO;
        let mut img = image(m);
        img[A_DEBOUNCE + 1] ^= 1; // broken check byte
        let s = m.parse(&img);
        assert_eq!(s.debounce_ms, DEB_KEEP);
        assert!(check_settings(m.caps, m.caps.dpi_max, &for_check(&s, m.caps), &s).is_ok());
        assert!(m.diff(&img, &m.patch(&img, &s, true).unwrap()).is_empty(), "255 writes nothing");
        let mut n = s.clone();
        n.debounce_ms = 0; // 0 ms is a real pick and is written
        assert!(!m.diff(&img, &m.patch(&img, &n, true).unwrap()).is_empty());
    }

    #[test]
    fn unreadable_fields_are_keep() {
        let m = &SPIRIT_PRO;
        let mut img = image(m);
        img[A_STAGE + 1] ^= 1; // broken check byte
        img[A_DPI + 3] ^= 1;
        let s = m.parse(&img);
        assert_eq!((s.active_stage, s.dpi[0], s.dpi[1]), (KEEP, KEEP as u16, 800));
        assert!(check_settings(m.caps, m.caps.dpi_max, &for_check(&s, m.caps), &s).is_ok());
        assert!(m.diff(&img, &m.patch(&img, &s, true).unwrap()).is_empty(), "KEEP writes nothing");
        let mut n = s.clone();
        n.active_stage = 1;
        n.dpi[0] = 400;
        let runs = m.diff(&img, &m.patch(&img, &n, true).unwrap());
        assert_eq!(runs.iter().map(|r| r.0).collect::<Vec<_>>(), vec![A_STAGE, A_DPI]);
        n.active_stage = 7;
        assert!(m.patch(&img, &n, true).is_err());
    }

    /// Only a stage that moved gives the stage popup (a battery / other status event re-reads the same stage).
    #[test]
    fn stage_popup_only_on_change() {
        let s = SPIRIT_PRO.parse(&image(&SPIRIT_PRO));
        assert!(!stage_moved(Some(&s), s.active_stage));
        assert!(stage_moved(Some(&s), 1));
        assert!(stage_moved(None, 1));
    }

    /// An unanswered write marks State stale; the re-read waits RESYNC_EVERY when it is not answered.
    #[test]
    fn failed_write_marks_state_stale() {
        let cx = Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut d = Compx::new(&SPIRIT_PRO);
        let r = d.write_fields(vec![(A_RATE, vec![8, check(&[8])]), (A_STAGE, vec![1, check(&[1])])]);
        assert!(r.is_err_and(|e| e.starts_with("tulis setting gagal")));
        assert!(d.resync.is_some());
        assert!(d.write_fields(Vec::new()).is_ok());
        d.resync_due(&cx); // no device: not answered
        assert!(d.resync.is_some_and(|t| t > Instant::now() + RESYNC_EVERY - Duration::from_secs(1)));
        assert!(cx.state().settings.is_none());
        assert_eq!(connect_note(true), None);
        assert!(connect_note(false).is_some_and(|n| n.contains("interface konfigurasi")));
    }

    #[test]
    fn battery() {
        let mut r = [0u8; LEN];
        r[6] = 73;
        r[7] = 1;
        assert_eq!(SPIRIT_PRO.parse_battery(&r), Battery { percent: Some(73), charging: true });
        r[6] = 0xFF;
        r[8] = 0x0F; // 4000 mV = point 15 of 20
        r[9] = 0xA0;
        assert_eq!(SPIRIT_PRO.parse_battery(&r).percent, Some(75));
        // no percent and 0 mV: no reading, not 0 %
        r[8] = 0;
        r[9] = 0;
        assert_eq!(SPIRIT_PRO.parse_battery(&r), Battery { percent: None, charging: true });
        assert_eq!(SPIRIT_PRO.battery_from_mv(3000), 0);
        assert_eq!(IRIS.battery_from_mv(4200), 100);
    }

    /// caps.dpi_ranges offer exactly what the encoder takes: every DPI the window may offer round-trips, every
    /// other value is refused by both the caps check and the driver.
    #[test]
    fn dpi_ranges_match_encoder() {
        for m in [&SPIRIT_PRO, &IRIS, &AERO] {
            let c = m.caps;
            for r in c.dpi_ranges {
                assert_eq!(r.min % r.step, 0, "{} range min on its step", c.id);
            }
            if let (Some(f), Some(l)) = (c.dpi_ranges.first(), c.dpi_ranges.last()) {
                assert_eq!((f.min, l.max), (c.dpi_min, c.dpi_max), "{}", c.id);
                assert!(c.dpi_ranges.windows(2).all(|w| w[0].max < w[1].min), "{} sorted", c.id);
            }
            let mut n = 0;
            for v in 0..=u16::MAX {
                let ok = super::super::dpi_valid(c, c.dpi_ranges, c.dpi_max, v);
                assert_eq!(ok, m.dpi_ok(v), "{} {v}", c.id);
                if ok {
                    n += 1;
                    assert_eq!(m.decode_dpi(&m.encode_dpi(v)), Some(v), "{} {v}", c.id);
                }
            }
            assert!(n > 100, "{}", c.id);
        }
        // the boundaries the window must never offer
        for (m, bad) in [
            (&SPIRIT_PRO, &[0u16, 25, 75, 26050][..]),
            (&IRIS, &[50, 150, 4100, 4300, 31900, 32200][..]),
            (&AERO, &[0, 25, 30050, 30150, 39950, 40100][..]),
        ] {
            for &v in bad {
                assert!(!super::super::dpi_valid(m.caps, m.caps.dpi_ranges, m.caps.dpi_max, v), "{} {v}", m.caps.id);
                assert!(!m.dpi_ok(v), "{} {v}", m.caps.id);
            }
        }
        for (m, good) in [(&IRIS, &[100u16, 4000, 4200, 32000][..]), (&AERO, &[50, 30000, 30100, 40000][..])] {
            for &v in good {
                assert!(m.dpi_ok(v), "{} {v}", m.caps.id);
            }
        }
    }

    #[test]
    fn stages_and_debounce() {
        for m in [&SPIRIT_PRO, &IRIS, &AERO] {
            assert_eq!(m.caps.max_stages as usize, m.slots, "{}", m.caps.id);
            assert!(m.caps.debounce_opts.is_empty(), "{}: any 0..=max", m.caps.id);
            // every debounce 0..=max goes through the caps check and the patch
            let img = image(m);
            let cur = m.parse(&img);
            for d in 0..=m.caps.debounce_max {
                let mut n = cur.clone();
                n.debounce_ms = d;
                check_settings(m.caps, m.caps.dpi_max, &n, &cur).unwrap();
                let out = m.patch(&img, &n, true).unwrap();
                assert_eq!(pair(&out, A_DEBOUNCE), Some(d));
            }
            let mut n = cur.clone();
            n.debounce_ms = m.caps.debounce_max + 1;
            assert!(check_settings(m.caps, m.caps.dpi_max, &n, &cur).is_err());
        }
        assert_eq!((CAPS_SPIRIT_PRO.max_stages, CAPS_IRIS.max_stages, CAPS_AERO.max_stages), (6, 5, 6));
    }

    /// Over the cable the only polling offered is the stored one (patch keeps it whatever is asked); the dongle
    /// takes caps. A stored rate that cannot be shown offers none over the cable.
    #[test]
    fn cable_limits_polling() {
        for m in [&SPIRIT_PRO, &IRIS, &AERO] {
            let mut img = image(m);
            put_pair(&mut img, A_RATE, 2); // 500 Hz stored
            let s = m.parse(&img);
            assert_eq!(m.limits(&s, true), None);
            let lim = m.limits(&s, false).unwrap();
            assert_eq!(lim.rates_hz, Some(vec![500]), "{}", m.caps.id);
            assert_eq!((lim.dpi_ranges, lim.debounce_opts), (None, None));
            for (i, hz) in m.caps.rates_hz.iter().enumerate() {
                let mut n = s.clone();
                n.rate_idx = i as u8 + 1;
                let out = m.patch(&img, &n, false).unwrap();
                assert_eq!(pair(&out, A_RATE), Some(2), "{} {hz}: kept over the cable", m.caps.id);
                assert!(m.patch(&img, &n, true).is_ok());
            }
            put_pair(&mut img, A_RATE, 64);
            let k = m.parse(&img);
            assert_eq!(m.limits(&k, false).unwrap().rates_hz, Some(vec![]), "{}", m.caps.id);
        }
    }

    #[test]
    fn quick_probe_timing() {
        // battery / wake-up probe and status follow-ups: one short try; settings and the first read keep 3 x 1 s
        assert_eq!(QUICK.0, 1);
        assert!((300..=500).contains(&QUICK.1));
        assert_eq!(FULL, (3, 1000));
    }
}
