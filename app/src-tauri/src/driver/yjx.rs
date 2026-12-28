//! Press Play NOVA Ergo v2 and ATLAS Lite: the same YJX chip and 64-byte `0x55` frame as our Spirit, on the same
//! VID/PID (wired A8A4:2255, dongle A8A5:2255, vendor collection on usage page 0xFF01). The three are told apart by
//! the HID product name with the official Hub's rules (`spirit::yjx_family`), so the Spirit driver keeps its own.
//!
//! Protocol: the official Press Play Hub WebHID drivers `nova-ergo-v2` and `atlas-lite` (useDevices-BdE2awtr.js,
//! read as text, never run). Both modules are copies of each other with these differences:
//! - frame `55 cmd type ck data[60]`, ck = sum of the first 50 (NOVA, `m_=(e,t=50)`) or 51 (ATLAS, `yv=(e,t=51)`)
//!   data bytes; settings replies `AA 0E A5 ck block[60]` use the same checksum (`g_` / `xv`).
//! - settings block magic: NOVA 0x2E (46), ATLAS 0x38 (56); HELLO (battery) and RD_SET send [magic].
//! - block offsets: rate 6, stage count 7 (always 6), active stage 8 (1-based), 6 x DPI u16 LE at 9, colours 21..38,
//!   debounce 47. NOVA: scroll direction 44, sensor 46 (never written by the Hub), sleep 48.
//!   ATLAS: sleep 44, LOD 45 mirrored at 46, ripple 48, angle snap 49.
//! - writes (Hub `writeAll`): WR_SET (block from the last read) -> 50 ms -> DPI_LIVE -> 30 ms -> RATE -> 50 ms, no
//!   reply awaited (`send`, not `request`); there is no save/commit command for settings.
//!
//! - buttons: RD_BTN / WR_BTN `[32,0,0,profile, records...]`, checksum over the first 36 data bytes. NOVA: 6 records
//!   and 4 constant ones behind them (`M_`), one profile. ATLAS: 8 records (`Iv`), 5 profiles. A record `FF FF FF FF`
//!   is the button's default (`k_` / `Pv`).
//! - macros: the Spirit's pool and frames (`Mf` / `Nf`, shared by the Hub; protocol.rs). The mouse cannot be asked
//!   what the pool holds. A macro record is `[112, slot, count, mode]` on the ATLAS (`Pf`) and `[112, slot, 0, mode]`
//!   on the NOVA (`Y_`), whose modes are numbered differently (`Model::macro_modes`).
//! - ATLAS profiles: the active one is block[4]; `activateProfile` writes the block as read with bytes 3 and 4 set.
//!
//! What we send is limited by `Model::allowed()` and, for writes, by what was read just before (`Yjx::guard_write`):
//! WR_SET changes only the setting fields below, or only the profile bytes in `set_profile`; WR_BTN changes only
//! remappable buttons, to a choice the Hub has. Never a rate outside 125..1000 Hz; the Hub has no firmware update,
//! pairing or factory reset for these mice and neither do we. See docs/nova-atlas-protocol.md.

use std::thread::sleep;
use std::time::{Duration, Instant};

use super::spirit::{smooth_battery, yjx_family};
use super::{check_settings, ButtonAction, Caps, Connect, Ctx, Driver, Extra, Onboard, CONFIG_DIR, OTHER_PROFILE, RAW_BUTTON};
use crate::device::Event;
use crate::hid;
use crate::prefs::Macro;
use crate::protocol::{self, Battery, Button, Firmware, Settings, DEFAULT_BUTTONS, MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE};

const VID_WIRED: u16 = 0xA8A4;
const VID_DONGLE: u16 = 0xA8A5;
const PID: u16 = 0x2255;
const USAGE_PAGE: u16 = 0xFF01;
const MODE_DONGLE: &str = "2.4 GHz";
const MODE_CABLE: &str = "Kabel USB";

const LEN: usize = 64;
type Frame = [u8; LEN];

// commands and types: `l_` / `mv` = {FW:3,RD_BTN:8,WR_BTN:9,BULK_WR:13,RD_SET:14,WR_SET:15,COMMIT:16,DPI_LIVE:34,
// RATE:35,HELLO:48,NOTIFY:250}, `u_` / `hv` = {READ:165,WRITE:174,PLAIN:0}. Only these are ever sent.
const FW: u8 = 0x03;
const RD_BTN: u8 = 0x08;
const WR_BTN: u8 = 0x09;
const BULK_WR: u8 = protocol::CMD_MACRO_WR;
const COMMIT: u8 = protocol::CMD_MACRO_COMMIT;
const RD_SET: u8 = 0x0E;
const WR_SET: u8 = 0x0F;
const DPI_LIVE: u8 = 0x22;
const RATE: u8 = 0x23;
const HELLO: u8 = 0x30;
const NOTIFY: u8 = 0xFA;
const READ: u8 = 0xA5;
const WRITE: u8 = 0xAE;
const PLAIN: u8 = 0x00;

// settings block offsets shared by both mice (`z` / `B` in the Hub)
/// ATLAS profile bytes: the profile a block is for, and the active one.
const B_PROFILE: usize = 3;
const B_ACTIVE: usize = 4;
const B_RATE: usize = 6;
const B_COUNT: usize = 7;
const B_STAGE: usize = 8;
const B_DPI: usize = 9;
const B_DEBOUNCE: usize = 47;

/// Hub request timeout (`request(e,t,{timeout:n=2e3})`) and retry helper (`P=async(e,t=2,n=120)`).
const REPLY_TIMEOUT: Duration = Duration::from_millis(2000);
const READ_TRIES: usize = 2;
/// Battery / wake-up probe: one short try, so a silent mouse does not block the worker for 2 s each time.
const QUICK_TIMEOUT: Duration = Duration::from_millis(400);
/// RD_SET tries when connect probes a path (a silent wrong path costs one timeout, not the Hub's 2 + 120 ms).
const PROBE_TRIES: usize = 1;

/// First data byte of RD_BTN / WR_BTN, and the data bytes their checksum covers (4 + 8 records).
const BTN_MAGIC: u8 = 0x20;
const BTN_CK: usize = 36;
const BTN_TRIES: usize = 3;
/// Pause after WR_BTN and after each macro frame.
const WRITE_PAUSE: Duration = Duration::from_millis(30);
/// Longest wait for the answer to a macro frame.
const MACRO_WAIT: Duration = Duration::from_millis(500);
/// Wispmouse play mode: until any button is pressed (compx_keys::MACRO_MODE_ANY).
const MACRO_MODE_ANY: u8 = 4;

/// How a mouse-specific setting sits in the block (see `Model::extras`).
#[derive(Clone, Copy)]
enum Field {
    /// The byte as is; shown only when it is one of the listed options.
    Raw(usize),
    /// ATLAS LOD: read `t[45]===2?2:1`, written to 45 and its mirror 46 (`t[B.LOD]=...,t[46]=t[B.LOD]`).
    Lod,
    /// ATLAS ripple / angle snap: read 0 or 2 = off, else on; written on=1 / off=2 (`e.ripple?1:2`).
    OnOff(usize),
}

/// Everything that differs between the two mice.
pub struct Model {
    pub caps: &'static Caps,
    /// Settings block magic, also the HELLO / RD_SET data byte.
    magic: u8,
    /// Data bytes covered by the checksum.
    ck_len: usize,
    /// DPI range the Hub accepts when reading (`O_` / `Nv`); anything else = wrong interface / placeholder block.
    read_dpi: (u16, u16),
    /// Block offset of the scroll direction byte (NOVA only).
    scroll: Option<usize>,
    /// (Settings.extras key, field) of `caps.extras`.
    extras: &'static [(&'static str, Field)],
    /// The button records the mouse stores, with their factory values (`k_` / `Pv`).
    buttons: &'static [Button],
    /// Constant records the Hub writes behind them (`M_`).
    buttons_tail: &'static [Button],
    /// (Wispmouse play mode, mode byte of the mouse)
    macro_modes: &'static [(u8, u8)],
    /// The macro record holds a play count (NOVA: always 0, it plays once).
    macro_count: bool,
}

// NOVA `sleepTimes` (10 s units): 1=10s, 3=30s, 6=1m, 12=2m, 18=3m, 90=15m, 180=30m
const SLEEP_NOVA: &[(u16, &str)] =
    &[(1, "10 dtk"), (3, "30 dtk"), (6, "1 mnt"), (12, "2 mnt"), (18, "3 mnt"), (90, "15 mnt"), (180, "30 mnt")];
// ATLAS `zv` (minutes): 0 Disabled, 2, 3, 5, 10, 15, 30, 60. The Hub's write formula
// `n>0?n===1?2:Math.max(2,Math.min(60,Math.round(n))):0` leaves every listed value unchanged.
const SLEEP_ATLAS: &[(u16, &str)] =
    &[(0, "Mati"), (2, "2 mnt"), (3, "3 mnt"), (5, "5 mnt"), (10, "10 mnt"), (15, "15 mnt"), (30, "30 mnt"), (60, "60 mnt")];
// ATLAS ripple / angle snap wire values: off is written as 2, on as 1 (not the shared 0/1 TOGGLE)
const ON_OFF: &[(u16, &str)] = &[(2, "Mati"), (1, "Nyala")];

static EXTRAS_NOVA: [Extra; 1] = [Extra { key: "sleep", label: "Tidur setelah", options: SLEEP_NOVA }];
static EXTRAS_ATLAS: [Extra; 4] = [
    Extra { key: "lod", label: "Lift-off distance", options: &[(1, "1 mm"), (2, "2 mm")] },
    Extra { key: "ripple", label: "Ripple control", options: ON_OFF },
    Extra { key: "angle_snap", label: "Angle snapping", options: ON_OFF },
    Extra { key: "sleep", label: "Tidur setelah", options: SLEEP_ATLAS },
];

const fn action(group: &'static str, label: &'static str, code: Button) -> ButtonAction {
    ButtonAction { group, label, code }
}

// Every choice of the Hub's button list (`B_` / `qv`, all marked confirmed) except its keyboard shortcuts, which the
// window builds itself (`keyboard_ok`).
static ACTIONS_NOVA: [ButtonAction; 31] = [
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0xF0, 1, 3, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
    action("Media", "Pemutar media", [0x30, 0x83, 1, 0]),
    action("Media", "Play / Pause", [0x30, 0xCD, 0, 0]),
    action("Media", "Lagu berikutnya", [0x30, 0xB5, 0, 0]),
    action("Media", "Lagu sebelumnya", [0x30, 0xB6, 0, 0]),
    action("Media", "Stop", [0x30, 0xB7, 0, 0]),
    action("Media", "Mute", [0x30, 0xE2, 0, 0]),
    action("Media", "Volume +", [0x30, 0xE9, 0, 0]),
    action("Media", "Volume −", [0x30, 0xEA, 0, 0]),
    action("Media", "Email", [0x30, 0x8A, 1, 0]),
    action("Media", "Kalkulator", [0x30, 0x92, 1, 0]),
    action("Media", "Komputer Saya", [0x30, 0x94, 1, 0]),
    action("Media", "Browser: cari", [0x30, 0x21, 2, 0]),
    action("Media", "Browser: beranda", [0x30, 0x23, 2, 0]),
    action("Media", "Browser: kembali", [0x30, 0x24, 2, 0]),
    action("Media", "Browser: maju", [0x30, 0x25, 2, 0]),
    action("Media", "Browser: berhenti", [0x30, 0x26, 2, 0]),
    action("Media", "Browser: muat ulang", [0x30, 0x27, 2, 0]),
    action("Media", "Browser: favorit", [0x30, 0x2A, 2, 0]),
    action("Media", "Kecerahan layar +", [0x30, 0x6F, 0, 0]),
    action("Media", "Kecerahan layar −", [0x30, 0x70, 0, 0]),
];
static ACTIONS_ATLAS: [ButtonAction; 15] = [
    action("Mouse", "Klik kiri", [0x20, 1, 0, 0]),
    action("Mouse", "Klik kanan", [0x20, 2, 0, 0]),
    action("Mouse", "Klik tengah", [0x20, 4, 0, 0]),
    action("Mouse", "Back", [0x20, 8, 0, 0]),
    action("Mouse", "Forward", [0x20, 16, 0, 0]),
    action("Mouse", "Scroll atas", [0x21, 0x38, 1, 0]),
    action("Mouse", "Scroll bawah", [0x21, 0x38, 0xFF, 0]),
    action("Mouse", "Nonaktif", [0, 0, 0, 0]),
    action("DPI", "Ganti stage DPI", [0xF0, 1, 3, 0]),
    action("DPI", "DPI +", [0xF0, 1, 1, 0]),
    action("DPI", "DPI −", [0xF0, 1, 2, 0]),
    action("Media", "Play / Pause", [0x30, 0xCD, 0, 0]),
    action("Media", "Mute", [0x30, 0xE2, 0, 0]),
    action("Media", "Volume +", [0x30, 0xE9, 0, 0]),
    action("Media", "Volume −", [0x30, 0xEA, 0, 0]),
];

/// Macros of both mice (`macro:{slots:10,maxEvents:200,maxDelay:255}`); the rest differs.
const fn onboard(remappable: &'static [usize], button_actions: &'static [ButtonAction], macro_modes: &'static [u8], macro_max_count: u8, profiles: u8) -> Onboard {
    Onboard {
        remappable,
        button_actions,
        macro_slots: protocol::MACRO_SLOTS as u8,
        macro_max_events: protocol::MACRO_MAX_EVENTS as u8,
        macro_max_delay: 255,
        macro_modes,
        macro_max_count,
        macro_whole_pool: true,
        profiles,
        profile_may_overwrite: profiles > 0,
        ..super::NO_ONBOARD
    }
}

// Left is locked: by the Hub on the NOVA (`locked:[0]`), by us on the ATLAS too, so there is always a left click.
// ATLAS slot 5 is hidden in the Hub (`hidden:[5]`): no such button.
const ONBOARD_NOVA: Onboard =
    onboard(&[1, 2, 3, 4, 5], &ACTIONS_NOVA, &[MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_TOGGLE, MACRO_MODE_ANY], 1, 0);
const ONBOARD_ATLAS: Onboard =
    onboard(&[1, 2, 3, 4, 6, 7], &ACTIONS_ATLAS, &[MACRO_MODE_COUNT, MACRO_MODE_HOLD, MACRO_MODE_ANY], 255, 5);

const fn caps(id: &'static str, name: &'static str, models: &'static [&'static str], dpi_min: u16, scroll: bool, extras: &'static [Extra], onboard: Onboard) -> Caps {
    Caps {
        id,
        name,
        models,
        verified: false,
        settings: true,
        dpi_min,
        dpi_max: 12000, // `f_=12e3` / `_v=12e3`
        dpi_step: 100,
        rates_hz: &[125, 250, 500, 1000], // `d_` / `gv`: idx 1..4, no higher rate exists for these mice
        // debounce (block 47) is offered by the Hub, but its option list lives in a UI chunk we do not have:
        // the byte is shown as read and kept, never changed
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        // the block holds 6 DPI values, stage count always 6
        max_stages: 6,
        scroll_reverse: scroll,
        buttons: true,
        macros: true,
        onboard_autoclick: false,
        battery: true,
        extras,
        reset: false,
        onboard,
        official_app: None,
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: &[(VID_WIRED, PID), (VID_DONGLE, PID)], // Hub filters `P_` / `Vv`
    }
}

pub static CAPS_NOVA: Caps = caps("nova-ergo-v2", "NOVA Ergo v2", &["NOVA Ergo v2"], 200, true, &EXTRAS_NOVA, ONBOARD_NOVA);
pub static CAPS_ATLAS: Caps = caps("atlas-lite", "ATLAS Lite", &["ATLAS Lite"], 100, false, &EXTRAS_ATLAS, ONBOARD_ATLAS);

pub static NOVA: Model = Model {
    caps: &CAPS_NOVA,
    magic: 0x2E,
    ck_len: 50,
    read_dpi: (200, 12000),
    scroll: Some(44),
    extras: &[("sleep", Field::Raw(48))],
    buttons: &[
        DEFAULT_BUTTONS[0], DEFAULT_BUTTONS[1], DEFAULT_BUTTONS[2], DEFAULT_BUTTONS[3], DEFAULT_BUTTONS[4], DEFAULT_BUTTONS[5],
    ],
    buttons_tail: &[[0x21, 0x38, 1, 0], [0x21, 0x38, 0xFF, 0], [0x21, 0xAA, 0, 0], [0x21, 0x61, 0, 0]],
    // `H_={ONCE:0,HOLD:2,UNTIL_OTHER_KEY:3,UNTIL_SAME_KEY:4}`
    macro_modes: &[(MACRO_MODE_COUNT, 0), (MACRO_MODE_HOLD, 2), (MACRO_MODE_ANY, 3), (MACRO_MODE_TOGGLE, 4)],
    macro_count: false,
};
pub static ATLAS: Model = Model {
    caps: &CAPS_ATLAS,
    magic: 0x38,
    ck_len: 51,
    read_dpi: (50, 50000),
    scroll: None,
    extras: &[("lod", Field::Lod), ("ripple", Field::OnOff(48)), ("angle_snap", Field::OnOff(49)), ("sleep", Field::Raw(44))],
    buttons: &[
        DEFAULT_BUTTONS[0], DEFAULT_BUTTONS[1], DEFAULT_BUTTONS[2], DEFAULT_BUTTONS[3],
        DEFAULT_BUTTONS[4], [0, 0, 0, 0], DEFAULT_BUTTONS[6], DEFAULT_BUTTONS[7],
    ],
    buttons_tail: &[],
    // `yf={COUNT:0,HOLD:2,UNTIL_CLICK:3}`, the last one labelled "Until any key"
    macro_modes: &[(MACRO_MODE_COUNT, 0), (MACRO_MODE_HOLD, 2), (MACRO_MODE_ANY, 3)],
    macro_count: true,
};

// ---------- frames ----------

fn sum(b: &[u8]) -> u8 {
    b.iter().fold(0u8, |a, x| a.wrapping_add(*x))
}

impl Model {
    /// NOVA `h_(e,t,n,r=50)` / ATLAS `bv(e,t,n)`: `i[0]=85,i[1]=e,i[2]=t; i[4+k]=n[k]; i[3]=m_(i.subarray(4),r)`.
    fn frame(&self, cmd: u8, typ: u8, data: &[u8]) -> Frame {
        let mut f = [0u8; LEN];
        f[0] = 0x55;
        f[1] = cmd;
        f[2] = typ;
        f[4..4 + data.len()].copy_from_slice(data);
        f[3] = sum(&f[4..4 + self.ck_len]);
        f
    }

    /// `request(FW, PLAIN)`
    pub fn req_firmware(&self) -> Frame {
        self.frame(FW, PLAIN, &[])
    }
    /// `request(HELLO, READ, [46])` / `[56]`: the battery level.
    pub fn req_hello(&self) -> Frame {
        self.frame(HELLO, READ, &[self.magic])
    }
    /// `request(RD_SET, READ, [46], {expect: e[4]===46})` / `[56]`
    pub fn req_settings(&self) -> Frame {
        self.frame(RD_SET, READ, &[self.magic])
    }
    /// `send(WR_SET, WRITE, C_(settings))` / `Ov(settings)`: the whole 60-byte block.
    pub fn req_write(&self, block: &[u8; 60]) -> Frame {
        self.frame(WR_SET, WRITE, block)
    }
    /// `sendDpiLive`: `send(DPI_LIVE, WRITE, [3,0,0,0,0,0,e.activeStage,t&255,t>>8&255])`, t = dpi[activeStage-1].
    pub fn req_dpi_live(&self, stage: u8, dpi: u16) -> Frame {
        self.frame(DPI_LIVE, WRITE, &[3, 0, 0, 0, 0, 0, stage, dpi as u8, (dpi >> 8) as u8])
    }
    /// `send(RATE, WRITE, [3,0,0,0,0,0,e.rateIdx])`
    pub fn req_rate(&self, rate_idx: u8) -> Frame {
        self.frame(RATE, WRITE, &[3, 0, 0, 0, 0, 0, rate_idx])
    }

    /// `request(RD_BTN, READ, [32,0,0,profile], {expect: t[7]===profile})`, profile from 0.
    pub fn req_buttons(&self, profile: u8) -> Frame {
        self.frame(RD_BTN, READ, &[BTN_MAGIC, 0, 0, profile])
    }
    /// `send(WR_BTN, READ, M_(profile,buttons), 36)` (NOVA) / `send(WR_BTN, READ, Iv(profile,buttons))` (ATLAS: no data
    /// behind byte 36, so its 51-byte checksum is the same).
    pub fn req_write_buttons(&self, profile: u8, records: &[Button]) -> Frame {
        let mut data = vec![BTN_MAGIC, 0, 0, profile];
        data.extend(records.iter().chain(self.buttons_tail).flatten());
        let mut f = self.frame(WR_BTN, READ, &data);
        f[3] = sum(&f[4..4 + BTN_CK]);
        f
    }

    fn dpi_ok(&self, dpi: u16) -> bool {
        let c = self.caps;
        (c.dpi_min..=c.dpi_max).contains(&dpi) && dpi % c.dpi_step == 0
    }

    /// Button tables the mouse has (NOVA: one).
    fn profiles(&self) -> u8 {
        self.caps.onboard.profiles.max(1)
    }

    /// The profile a settings block says is active, from 0; None when it names one the mouse does not have.
    fn active_profile(&self, b: &[u8; 60]) -> Option<u8> {
        if self.caps.onboard.profiles == 0 {
            return Some(0);
        }
        (b[B_ACTIVE] < self.caps.onboard.profiles).then_some(b[B_ACTIVE])
    }

    /// `State.profile` of a settings block.
    fn shown_profile(&self, b: &[u8; 60]) -> Option<u8> {
        self.active_profile(b).filter(|_| self.caps.onboard.profiles > 0).map(|p| p + 1)
    }

    // ---------- buttons ----------

    /// The records of an RD_BTN reply for `profile` (`j_` / `A_`): checksum over 36 bytes, FF FF FF FF = default.
    pub fn button_records(&self, r: &[u8], profile: u8) -> Result<Vec<Button>, String> {
        if r.len() != LEN || r[0] != 0xAA || r[1] != RD_BTN || r[4] != BTN_MAGIC || r[7] != profile {
            return Err("bukan balasan tombol".into());
        }
        if r[3] != sum(&r[4..4 + BTN_CK]) {
            return Err("checksum tombol tidak cocok".into());
        }
        Ok(self.buttons.iter().enumerate().map(|(i, d)| if record(r, i) == [0xFF; 4] { *d } else { record(r, i) }).collect())
    }

    /// The mouse's record for a Wispmouse button code; None when the Hub has no such choice for button `i`.
    fn encode_button(&self, i: usize, b: Button) -> Option<Button> {
        match b {
            [0x70, slot, count, mode] => {
                let &(_, wire) = self.macro_modes.iter().find(|m| m.0 == mode)?;
                let most = if mode == MACRO_MODE_COUNT && self.macro_count { 255 } else { 1 };
                if slot >= self.caps.onboard.macro_slots || !(1..=most).contains(&count) {
                    return None;
                }
                Some([0x70, slot, if self.macro_count { count } else { 0 }, wire])
            }
            [0x10, mods, key, 0] => keyboard_ok(mods, key).then_some(b),
            _ => (b == self.buttons[i] || self.caps.onboard.button_actions.iter().any(|a| a.code == b)).then_some(b),
        }
    }

    /// Wispmouse code of record `r` on button `i`; one the app cannot name is `[RAW_BUTTON, first three bytes]`.
    fn decode_button(&self, i: usize, r: Button) -> Button {
        let code = match r {
            [0x70, slot, count, wire] => {
                let mode = self.macro_modes.iter().find(|m| m.1 == wire).map_or(0xFF, |m| m.0);
                [0x70, slot, if self.macro_count { count } else { 1 }, mode]
            }
            r => r,
        };
        if self.encode_button(i, code) == Some(r) {
            code
        } else {
            [RAW_BUTTON, r[0], r[1], r[2]]
        }
    }

    /// The records in the window's eight slots. The NOVA has no records for the wheel, so it shows the stock ones.
    fn shown_buttons(&self, records: &[Button]) -> [Button; 8] {
        std::array::from_fn(|i| records.get(i).map_or(DEFAULT_BUTTONS[i], |r| self.decode_button(i, *r)))
    }

    /// `cur` (as read) with the buttons of `new` that differ; every other record stays byte for byte.
    fn patch_buttons(&self, cur: &[Button], new: &[Button; 8]) -> Result<Vec<Button>, String> {
        let shown = self.shown_buttons(cur);
        let mut out = cur.to_vec();
        for i in (0..8).filter(|&i| new[i] != shown[i] && new[i] != super::UNKNOWN_BUTTON) {
            if !self.caps.onboard.remappable.contains(&i) {
                return Err(format!("tombol {} tidak boleh diubah", i + 1));
            }
            out[i] = self.encode_button(i, new[i]).ok_or_else(|| format!("aksi tombol {} tidak dikenal", i + 1))?;
        }
        Ok(out)
    }

    /// `f` writes the button table read last (`old`: profile, records), with only remappable buttons changed, each to
    /// a choice of the Hub.
    fn buttons_write_ok(&self, (profile, old): &(u8, Vec<Button>), f: &Frame) -> bool {
        let new: Vec<Button> = (0..self.buttons.len()).map(|i| record(f, i)).collect();
        *f == self.req_write_buttons(*profile, &new)
            && old.len() == new.len()
            && (0..new.len()).all(|i| {
                new[i] == old[i] || self.caps.onboard.remappable.contains(&i) && self.decode_button(i, new[i])[0] != RAW_BUTTON
            })
    }

    /// The only frames this driver sends to this model.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn allowed(&self, f: &Frame) -> bool {
        self.allowed_with(f, None)
    }

    /// `allowed`, where a WR_SET may also carry a stage DPI outside caps when it is exactly the value `old` (the
    /// block read in this apply) holds in that slot and the Hub would read it (`read_dpi`): a stored DPI the window
    /// shows as KEEP (0) goes back unchanged, so a value set elsewhere does not block every other setting.
    pub fn allowed_with(&self, f: &Frame, old: Option<&[u8; 60]>) -> bool {
        if [BULK_WR, COMMIT].contains(&f[1]) {
            return protocol::allowed(f); // fixed check bytes, exactly the Hub's shape
        }
        let covered = if f[1] == WR_BTN { BTN_CK } else { self.ck_len };
        if f[0] != 0x55 || f[3] != sum(&f[4..4 + covered]) {
            return false;
        }
        let zero = |r: std::ops::Range<usize>| f[r].iter().all(|&b| b == 0);
        match (f[1], f[2]) {
            (FW, PLAIN) => zero(4..LEN),
            (HELLO, READ) | (RD_SET, READ) => f[4] == self.magic && zero(5..LEN),
            (WR_SET, WRITE) => {
                let b = &f[4..];
                b[0] == self.magic
                    && b[B_COUNT] == 6
                    && (1..=4).contains(&b[B_RATE])
                    && (1..=6).contains(&b[B_STAGE])
                    && (0..6).all(|i| {
                        let v = dpi_at(b, i);
                        self.dpi_ok(v)
                            || old.is_some_and(|o| dpi_at(o, i) == v && (self.read_dpi.0..=self.read_dpi.1).contains(&v))
                    })
            }
            (DPI_LIVE, WRITE) => {
                f[4] == 3 && zero(5..10) && (1..=6).contains(&f[10]) && self.dpi_ok(u16::from_le_bytes([f[11], f[12]])) && zero(13..LEN)
            }
            (RD_BTN, READ) => f[4] == BTN_MAGIC && zero(5..7) && f[7] < self.profiles() && zero(8..LEN),
            // the records are checked against the table read before (`buttons_write_ok`)
            (WR_BTN, READ) => {
                let tail = 8 + 4 * self.buttons.len();
                let end = tail + 4 * self.buttons_tail.len();
                f[4] == BTN_MAGIC
                    && zero(5..7)
                    && f[7] < self.profiles()
                    && f[tail..end] == *self.buttons_tail.as_flattened()
                    && zero(end..LEN)
            }
            (RATE, WRITE) => f[4] == 3 && zero(5..10) && (1..=4).contains(&f[10]) && zero(11..LEN),
            _ => false,
        }
    }

    // ---------- settings block ----------

    /// Block offsets we may change; every other byte goes back exactly as the mouse sent it.
    fn fields(&self) -> Vec<usize> {
        let mut f = vec![B_RATE, B_STAGE];
        f.extend(B_DPI..B_DPI + 12);
        f.extend(self.scroll);
        for &(_, field) in self.extras {
            match field {
                Field::Raw(a) | Field::OnOff(a) => f.push(a),
                Field::Lod => f.extend([45, 46]),
            }
        }
        f.sort();
        f
    }

    /// `new` differs from `old` only in the setting fields (read-modify-write: unknown bytes stay as read).
    fn only_fields_changed(&self, old: &[u8; 60], new: &[u8]) -> bool {
        let fields = self.fields();
        new.len() == 60 && (0..60).all(|i| new[i] == old[i] || fields.contains(&i))
    }

    /// `b` as `activateProfile` sends it: `n[3]=e&255,n[4]=e&255`, everything else as read. `profile` from 0.
    fn profile_block(b: &[u8; 60], profile: u8) -> [u8; 60] {
        let mut n = *b;
        n[B_PROFILE] = profile;
        n[B_ACTIVE] = profile;
        n
    }

    /// A settings reply the Hub would accept: `AA 0E`, data[4] = magic (`expect`), checksum (`g_` / `xv`).
    /// Returns the 60-byte block.
    pub fn settings_block(&self, r: &[u8]) -> Result<[u8; 60], String> {
        if r.len() != LEN || r[0] != 0xAA || r[1] != RD_SET || r[4] != self.magic {
            return Err("bukan balasan setting".into());
        }
        if r[3] != sum(&r[4..4 + self.ck_len]) {
            return Err("checksum setting tidak cocok".into());
        }
        let mut b = [0u8; 60];
        b.copy_from_slice(&r[4..]);
        Ok(b)
    }

    fn extra_value(&self, b: &[u8; 60], key: &str, field: Field) -> Option<u16> {
        let v = match field {
            Field::Raw(a) => b[a] as u16,
            Field::Lod => if b[45] == 2 { 2 } else { 1 },
            Field::OnOff(a) => if b[a] == 0 || b[a] == 2 { 2 } else { 1 },
        };
        let x = self.caps.extras.iter().find(|x| x.key == key)?;
        x.options.iter().any(|(w, _)| *w == v).then_some(v)
    }

    /// Settings shown in the window. Err when the block is not plausible (Hub `O_` / `Nv`, plus a rate check):
    /// the wrong interface, or a dongle answering for a mouse that is not there.
    /// A stored DPI the Hub reads but Wispmouse could not set (outside caps, e.g. 50 or 12050 on the ATLAS) is shown
    /// as `KEEP_DPI` (0): nothing typed in, written back exactly as stored unless the user sets a value.
    pub fn parse(&self, b: &[u8; 60]) -> Result<Settings, String> {
        let raw: [u16; 6] = std::array::from_fn(|i| dpi_at(b, i));
        let sane = b[0] == self.magic
            && b[B_COUNT] == 6
            && (1..=6).contains(&b[B_STAGE])
            && (1..=4).contains(&b[B_RATE])
            && raw.iter().all(|d| (self.read_dpi.0..=self.read_dpi.1).contains(d));
        if !sane {
            return Err("data setting dari mouse tidak valid (coba lagi, atau cabut salah satu: kabel/dongle)".into());
        }
        let dpi = crate::protocol::stages(raw.map(|d| if self.dpi_ok(d) { d } else { KEEP_DPI }));
        Ok(Settings {
            rate_idx: b[B_RATE],
            dpi_count: 6,
            active_stage: b[B_STAGE],
            dpi,
            // NOVA S_: `scrollDirection:+(t[44]===1)`
            scroll_reversed: self.scroll.is_some_and(|a| b[a] == 1),
            debounce_ms: b[B_DEBOUNCE],
            extras: self.extras.iter().filter_map(|&(k, f)| self.extra_value(b, k, f).map(|v| (k.to_string(), v))).collect(),
        })
    }

    /// `b` with `new` written in, like C_ / Ov but touching only the fields that differ from what `b` shows.
    pub fn patch(&self, b: &[u8; 60], new: &Settings) -> Result<[u8; 60], String> {
        let cur = self.parse(b)?;
        let mut out = *b;
        if new.debounce_ms != cur.debounce_ms {
            return Err("Debounce mouse ini belum bisa diubah dari Wispmouse.".into());
        }
        if new.rate_idx != cur.rate_idx {
            out[B_RATE] = new.rate_idx;
        }
        if new.active_stage != cur.active_stage {
            out[B_STAGE] = new.active_stage;
        }
        for i in 0..6 {
            // KEEP (0) keeps the stored value
            if new.dpi[i] != KEEP_DPI && new.dpi[i] != cur.dpi[i] {
                if !self.dpi_ok(new.dpi[i]) {
                    return Err(format!("DPI {} tidak didukung mouse ini", new.dpi[i]));
                }
                out[B_DPI + 2 * i..B_DPI + 2 * i + 2].copy_from_slice(&new.dpi[i].to_le_bytes());
            }
        }
        if new.scroll_reversed != cur.scroll_reversed {
            let Some(a) = self.scroll else { return Err("Mouse ini tidak punya pengaturan arah scroll.".into()) };
            out[a] = new.scroll_reversed as u8; // `t[z.SCROLL]=+!!e.scrollDirection`
        }
        for &(k, field) in self.extras {
            let Some(&v) = new.extras.get(k) else { continue };
            if cur.extras.get(k) == Some(&v) {
                continue;
            }
            if !self.caps.extras.iter().any(|x| x.key == k && x.options.iter().any(|o| o.0 == v)) {
                return Err(format!("nilai {v} tidak valid untuk {k}"));
            }
            match field {
                Field::Raw(a) | Field::OnOff(a) => out[a] = v as u8,
                Field::Lod => {
                    out[45] = v as u8;
                    out[46] = v as u8;
                }
            }
        }
        Ok(out)
    }

    /// Battery from the HELLO reply (`D_` / `Mv`): `t=e.subarray(4),n=t[4]; n===0||n>100?null:{percent:n,charging:t[5]===1}`.
    pub fn parse_battery(&self, r: &[u8]) -> Option<Battery> {
        if r.len() < 10 || r[0] != 0xAA || r[1] != HELLO {
            return None;
        }
        let pct = r[8];
        Some(Battery { percent: (1..=100).contains(&pct).then_some(pct), charging: r[9] == 1, ..Battery::now() })
    }

    /// FW reply (`E_` / `jv`), t = data[4..]: name t[4..16], receiver t[16..19], mouse version t[19..22].
    pub fn parse_firmware(&self, r: &[u8]) -> Firmware {
        let t = &r[4..];
        let rcv = &t[16..19];
        let receiver = if rcv.iter().all(|c| (32..=126).contains(c)) {
            ascii(rcv)
        } else {
            rcv.iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
        };
        Firmware {
            name: ascii(&t[4..16]),
            receiver,
            mouse: ascii(&t[19..22]),
            model: self.caps.models[0].into(),
            max_dpi: self.caps.dpi_max,
        }
    }
}

fn copy_failed(e: impl std::fmt::Display) -> String {
    format!("gagal menyimpan cadangan isi mouse, tidak ada yang diubah: {e}")
}

/// Saves what a mouse held as `<dir>/<id>-profil<profile>-<time>.json`. Files are never replaced, and the same content is
/// not saved twice.
pub(super) fn save_copy(dir: Option<std::path::PathBuf>, id: &str, profile: &str, data: serde_json::Value) -> Result<(), String> {
    let dir = dir.ok_or_else(|| copy_failed("folder config tidak ada"))?;
    let name = format!("{id}-profil{profile}-");
    let same = |p: std::path::PathBuf| {
        let old = std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
        old.is_some_and(|o| o["data"] == data)
    };
    let mut had = std::fs::read_dir(&dir).into_iter().flatten().flatten();
    if had.any(|e| e.file_name().to_string_lossy().starts_with(&name) && same(e.path())) {
        return Ok(());
    }
    let now = crate::history::now();
    let path = (0..).map(|i| dir.join(format!("{name}{}.json", now + i))).find(|p| !p.exists()).unwrap_or_default();
    let file = serde_json::json!({ "mouse": id, "profile": profile, "time": now, "data": data });
    let tmp = path.with_extension("tmp");
    std::fs::create_dir_all(&dir)
        .and_then(|_| std::fs::write(&tmp, file.to_string()))
        .and_then(|_| std::fs::rename(&tmp, &path))
        .map_err(copy_failed)
}

/// Button record `i` of an RD_BTN reply or WR_BTN frame.
fn record(f: &[u8], i: usize) -> Button {
    std::array::from_fn(|k| f[8 + 4 * i + k])
}

/// A keyboard button the Hub can make (`K_` / `Qv`: modifiers Ctrl 1, Shift 2, Alt 4, Win 8 and a key of its list `I`).
fn keyboard_ok(mods: u8, key: u8) -> bool {
    mods <= 0x0F && matches!(key, 4..=49 | 51..=99 | 224..=231)
}

/// Shown DPI of a stored value Wispmouse cannot set; 0 in a request keeps the stored value.
const KEEP_DPI: u16 = 0;

/// Stage `i`'s DPI in a settings block (u16 LE at 9 + 2i).
fn dpi_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[B_DPI + 2 * i], b[B_DPI + 2 * i + 1]])
}

/// `new` for `check_settings`, which wants every DPI in range: a KEEP (0) stage keeps the stored value, so a valid
/// value stands in for it, only for the check (`patch` writes nothing for it).
fn for_check(new: &Settings, c: &Caps) -> Settings {
    let mut s = new.clone();
    for d in s.dpi.iter_mut() {
        if *d == KEEP_DPI {
            *d = c.dpi_min;
        }
    }
    s
}

/// Battery from a HELLO reply as shown: the charging-dock flag (battery note) and the cable mean charging, the
/// Spirit's smoothing applies (same chip), and an unknown level (Hub: 0 or > 100 = null) keeps the last known one.
/// None when the level is unknown and nothing says charging (the Hub drops such a reading too).
fn battery_shown(mut b: Battery, dock: bool, cable: bool, via_cable: bool, prev: Option<&Battery>) -> Option<Battery> {
    b.charging |= dock;
    if b.percent.is_none() && !(b.charging || cable) {
        return None;
    }
    Some(smooth_battery(b, cable, via_cable, prev).keep(prev))
}

fn ascii(b: &[u8]) -> String {
    b.iter().filter(|c| (32..=126).contains(*c)).map(|&c| c as char).collect::<String>().trim().to_string()
}

/// DPI-button notification (`Id(t,6)`): `AA FA .. .. .. .. .. .. 10 stage`, stage 1..6. Returns the 1-based stage.
pub fn parse_notify(r: &[u8]) -> Option<u8> {
    if r.len() < 10 || r[0] != 0xAA || r[1] != NOTIFY || r[8] != 0x10 {
        return None;
    }
    (1..=6).contains(&r[9]).then_some(r[9])
}

/// The Hub's `writeAll` frames for the patched block `want`, with their pauses: WR_SET, DPI_LIVE (the active stage's
/// DPI as it will be stored), RATE. DPI_LIVE is left out when that stage keeps a stored value outside caps (KEEP):
/// the whitelist never lets such a value out in a DPI_LIVE, and WR_SET already carries it unchanged.
fn write_steps(m: &Model, want: &[u8; 60]) -> Vec<(Frame, u64)> {
    let stage = want[B_STAGE];
    let live = dpi_at(want, (stage.clamp(1, 6) - 1) as usize);
    let mut steps = vec![(m.req_write(want), 50)];
    if m.dpi_ok(live) {
        steps.push((m.req_dpi_live(stage, live), 30));
    }
    steps.push((m.req_rate(want[B_RATE]), 50));
    steps
}

/// Battery notification of this chip: `AA FA .. [8]=0xD0`, `[9]` = percent 1..100, `[10]` = 1 while charging. Seen
/// on the user's Spirit (same YJX chip and frame, protocol.rs `Notify::Battery`) when the mouse is put on / taken off
/// the charging dock; the HELLO reply never sets its charging flag for the dock.
pub fn parse_battery_note(r: &[u8]) -> Option<Battery> {
    if r.len() < 11 || r[0] != 0xAA || r[1] != NOTIFY || r[8] != 0xD0 || !(1..=100).contains(&r[9]) {
        return None;
    }
    Some(Battery { percent: Some(r[9]), charging: r[10] == 1, ..Battery::now() })
}

/// At most this many queued input reports are drained in one go (send / pump), so a device that never stops
/// sending cannot keep the worker spinning.
const MAX_DRAIN: usize = 64;

/// Windows input reports start with the report ID (0 here); strip it.
fn strip(r: &[u8]) -> &[u8] {
    if r.len() == LEN + 1 && r[0] == 0 {
        &r[1..]
    } else {
        r
    }
}

// ---------- driver ----------

pub struct Yjx {
    model: &'static Model,
    dev: Option<hid::Device>,
    /// (dongle present, cable present) when opened.
    present: (bool, bool),
    /// Last DPI stage the mouse reported on its own, not handled yet.
    notified: Option<u8>,
    /// The last valid settings block read from the mouse: a WR_SET may only differ from it in the setting fields
    /// (checked in `send`).
    last_block: Option<[u8; 60]>,
    /// The last button table read (profile from 0, records): a WR_BTN may only differ from it in remappable buttons.
    last_buttons: Option<(u8, Vec<Button>)>,
    /// Profile `set_profile` is switching to (from 0): only then may a WR_SET change the profile bytes.
    switching: Option<u8>,
    /// Profiles whose original contents are on disk since the mouse was opened (see `backup`).
    saved: Vec<Option<u8>>,
    #[cfg(test)]
    sim: Option<tests::Sim>,
    /// Battery notification (D0) not handled yet.
    bat_note: Option<Battery>,
    /// The last battery notification said "charging" (charging dock: HELLO keeps its flag at 0).
    dock_charging: bool,
}

impl Yjx {
    pub fn new(model: &'static Model) -> Self {
        Yjx {
            model,
            dev: None,
            present: (false, false),
            notified: None,
            last_block: None,
            last_buttons: None,
            switching: None,
            saved: vec![],
            #[cfg(test)]
            sim: None,
            bat_note: None,
            dock_charging: false,
        }
    }

    /// Config-interface paths of this mouse (cable ones first, then the dongle), told apart from the Spirit and
    /// from each other by product name. Lists and queries only; nothing is sent.
    fn scan(&self) -> Vec<(String, bool)> {
        let mut out = Vec::new();
        for (vid, dongle) in [(VID_WIRED, false), (VID_DONGLE, true)] {
            for (path, name) in hid::find_named(vid, PID, USAGE_PAGE, None) {
                if yjx_family(vid, &name) == self.model.caps.id {
                    out.push((path, dongle));
                }
            }
        }
        out
    }

    /// Per side (cable / dongle), only the paths whose output report fits our 64-byte frame (+ report ID), when
    /// any do: Windows lists the collections of one interface separately, and an input-only one refuses every
    /// write (like `icarus::path`). Order is kept: cable first.
    fn prefer_fitting(paths: Vec<(String, bool)>, fits: impl Fn(&str) -> bool) -> Vec<(String, bool)> {
        let ok: Vec<bool> = paths.iter().map(|(p, _)| fits(p)).collect();
        let side_fits = |d: bool| paths.iter().zip(&ok).any(|((_, pd), &f)| *pd == d && f);
        let (dongle_fits, cable_fits) = (side_fits(true), side_fits(false));
        paths
            .into_iter()
            .zip(ok)
            .filter(|((_, d), f)| *f || !if *d { dongle_fits } else { cable_fits })
            .map(|(p, _)| p)
            .collect()
    }

    fn presence(paths: &[(String, bool)]) -> (bool, bool) {
        (paths.iter().any(|p| p.1), paths.iter().any(|p| !p.1))
    }

    fn drop_device(&mut self, cx: &Ctx, why: String) {
        self.release();
        cx.update(|s| {
            s.responding = false;
            s.error = Some(why);
        });
    }

    /// Handle one input report seen outside a reply wait: the DPI-stage and battery notifications.
    fn note(&mut self, r: &[u8]) {
        if let Some(stage) = parse_notify(r) {
            self.notified = Some(stage);
        } else if let Some(b) = parse_battery_note(r) {
            self.dock_charging = b.charging;
            self.bat_note = Some(b);
        }
    }

    /// A write must be what the mouse sent last with only known parts changed: the setting fields, the two profile
    /// bytes while switching, or remappable buttons.
    fn guard_write(&self, f: &Frame) -> Result<(), String> {
        let m = self.model;
        let ok = match f[1] {
            WR_SET => self.last_block.is_some_and(|old| match self.switching {
                Some(p) => p < m.caps.onboard.profiles && f[4..] == Model::profile_block(&old, p),
                None => m.only_fields_changed(&old, &f[4..]),
            }),
            WR_BTN => self.last_buttons.as_ref().is_some_and(|old| m.buttons_write_ok(old, f)),
            _ => true,
        };
        if ok {
            Ok(())
        } else {
            Err("isi yang ditulis berubah di luar field yang dikenal".into())
        }
    }

    /// Sends one whitelisted frame without waiting (the Hub's `send`). Stale input is drained first.
    fn send(&mut self, f: &Frame) -> Result<(), String> {
        if !self.model.allowed_with(f, self.last_block.as_ref()) {
            return Err(format!("frame {:02X?} tidak ada di whitelist {}", &f[..12], self.model.caps.name));
        }
        self.guard_write(f)?;
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.take(f);
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; 65];
        let mut seen = Vec::new();
        for _ in 0..MAX_DRAIN {
            match dev.read_timeout(&mut buf, 0) {
                Ok(n) if n > 0 => seen.push(strip(&buf[..n]).to_vec()),
                _ => break,
            }
        }
        let res = dev.write_report(0, f).map(|_| ());
        for r in seen {
            self.note(&r);
        }
        res
    }

    /// Sends one whitelisted frame and waits for `AA <cmd>` (and `expect`), like the Hub's `request`.
    /// Notifications (`AA FA`) never count as a reply.
    fn request(&mut self, f: &Frame, expect: impl Fn(&[u8]) -> bool) -> Result<Frame, String> {
        self.request_with(f, expect, REPLY_TIMEOUT)
    }

    /// `request` waiting at most `wait` for the reply.
    fn request_with(&mut self, f: &Frame, expect: impl Fn(&[u8]) -> bool, wait: Duration) -> Result<Frame, String> {
        self.send(f)?;
        self.reply(f, expect, wait)
    }

    /// Waits for the answer to `f`.
    fn reply(&mut self, f: &Frame, expect: impl Fn(&[u8]) -> bool, wait: Duration) -> Result<Frame, String> {
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return sim.reply.take().filter(|r| r[1] == f[1] && expect(r)).ok_or("mouse tidak merespon".into());
        }
        let dev = self.dev.as_mut().ok_or("device belum dibuka")?;
        let mut buf = [0u8; 65];
        let mut seen = Vec::new();
        let end = Instant::now() + wait;
        let mut out = Err("mouse tidak merespon (sleep / jauh dari dongle?)".to_string());
        while let Some(left) = end.checked_duration_since(Instant::now()) {
            let n = match dev.read_timeout(&mut buf, left.as_millis().max(1) as i32) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    out = Err(e);
                    break;
                }
            };
            let r = strip(&buf[..n]);
            if r.len() == LEN && r[0] == 0xAA && r[1] == f[1] && r[1] != NOTIFY && expect(r) {
                let mut fr = [0u8; LEN];
                fr.copy_from_slice(r);
                out = Ok(fr);
                break;
            }
            seen.push(r.to_vec());
        }
        for r in seen {
            self.note(&r);
        }
        out
    }

    /// RD_SET with the Hub's retries (2 tries, 120 ms apart): the raw block and the settings it shows.
    fn read_settings(&mut self) -> Result<([u8; 60], Settings), String> {
        self.read_settings_tries(READ_TRIES)
    }

    fn read_settings_tries(&mut self, tries: usize) -> Result<([u8; 60], Settings), String> {
        let m = self.model;
        let mut last = String::new();
        for attempt in 0..tries {
            if attempt > 0 {
                sleep(Duration::from_millis(120));
            }
            let res = self
                .request(&m.req_settings(), |r| r[4] == m.magic)
                .and_then(|r| m.settings_block(&r))
                .and_then(|b| m.parse(&b).map(|s| (b, s)));
            match res {
                Ok(x) => {
                    self.last_block = Some(x.0);
                    return Ok(x);
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// RD_BTN with the Hub's retries (3 tries, 120 ms apart).
    fn read_buttons(&mut self, profile: u8) -> Result<Vec<Button>, String> {
        let m = self.model;
        let mut last = String::new();
        for attempt in 0..BTN_TRIES {
            if attempt > 0 {
                sleep(Duration::from_millis(120));
            }
            match self.request(&m.req_buttons(profile), |r| r[7] == profile).and_then(|r| m.button_records(&r, profile)) {
                Ok(b) => {
                    self.last_buttons = Some((profile, b.clone()));
                    return Ok(b);
                }
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    /// The settings to build a change on: fresh, and from the profile State shows. On another profile everything is
    /// read again and the user applies again.
    fn fresh_block(&mut self, cx: &Ctx) -> Result<([u8; 60], Settings), String> {
        let x = self.read_settings().map_err(|e| format!("baca setting gagal: {e}"))?;
        if self.model.shown_profile(&x.0) != cx.state().profile {
            self.read_all(cx);
            return Err(OTHER_PROFILE.into());
        }
        Ok(x)
    }

    fn backup_dir(&self) -> Option<std::path::PathBuf> {
        #[cfg(test)]
        if let Some(sim) = &self.sim {
            return Some(sim.dir.clone());
        }
        CONFIG_DIR.get().map(|d| d.join("mouse-backup"))
    }

    /// Saves the settings block and every button table before Wispmouse changes buttons or switches the profile for
    /// the first time since the mouse was opened. Files are never replaced, and the same content is not saved twice.
    /// No file, no write. The macro memory cannot be read from these mice, so there is no copy of it.
    fn backup(&mut self, block: &[u8; 60]) -> Result<(), String> {
        let m = self.model;
        let shown = m.shown_profile(block);
        if self.saved.contains(&shown) {
            return Ok(());
        }
        let hex = |b: &[u8]| b.iter().map(|b| format!("{b:02X}")).collect::<String>();
        let mut data = serde_json::Map::new();
        data.insert("settings".into(), hex(block).into());
        for p in 0..m.profiles() {
            let b = self.read_buttons(p).map_err(copy_failed)?;
            data.insert(format!("buttons-{}", p + 1), hex(b.as_flattened()).into());
        }
        let profile = shown.map_or("x".to_string(), |p| p.to_string());
        save_copy(self.backup_dir(), m.caps.id, &profile, data.into())?;
        self.saved.push(shown);
        Ok(())
    }

    /// WR_BTN and the table read back. `old`: the table as read before this change.
    fn write_buttons(&mut self, profile: u8, old: &[Button], records: &[Button]) -> Result<Vec<Button>, String> {
        self.last_buttons = Some((profile, old.to_vec()));
        self.send(&self.model.req_write_buttons(profile, records))?;
        sleep(WRITE_PAUSE);
        self.read_buttons(profile).map_err(|e| format!("read-back tombol gagal: {e}"))
    }

    /// HELLO (battery), waiting at most `wait` for the reply.
    fn hello(&mut self, cx: &Ctx, wait: Duration) -> Option<Battery> {
        let m = self.model;
        let r = self.request_with(&m.req_hello(), |_| true, wait).ok()?;
        let b = m.parse_battery(&r)?;
        let st = cx.state();
        let via_cable = st.mode.as_deref() == Some(MODE_CABLE);
        let shown = battery_shown(b, self.dock_charging, st.cable, via_cable, st.battery.as_ref());
        if shown.is_none() {
            cx.level_is_old();
        }
        shown
    }

    /// Passes on what the mouse sent on its own: the battery notification and the DPI-button stage.
    fn emit_stage(&mut self, cx: &Ctx) {
        if let Some(raw) = self.bat_note.take() {
            let st = cx.state();
            let b = smooth_battery(raw, st.cable, false, st.battery.as_ref());
            cx.update(|s| {
                s.battery = Some(b);
                s.responding = true;
            });
        }
        if let Some(stage) = self.notified.take() {
            cx.update_event(
                |s| {
                    if let Some(set) = s.settings.as_mut() {
                        set.active_stage = stage;
                    }
                    s.responding = true;
                },
                Event::DpiButton(stage),
            );
        }
    }
}

impl Driver for Yjx {
    fn caps(&self) -> &'static Caps {
        self.model.caps
    }

    /// Cable first (it reaches the mouse directly). A path that opens but does not give a valid settings block is
    /// skipped, except the last one, which is kept so a sleeping mouse behind its dongle still shows as connected.
    fn connect(&mut self, cx: &Ctx) -> Connect {
        let paths = self.scan();
        if paths.is_empty() {
            return Connect::Absent;
        }
        let (dongle, cable) = Self::presence(&paths);
        let paths = Self::prefer_fitting(paths, |p| hid::collection(p).is_some_and(|c| c.out_len as usize > LEN));
        let n = paths.len();
        let mut last_err = None;
        for (i, (path, is_dongle)) in paths.into_iter().enumerate() {
            let d = match hid::Device::open(&path) {
                Ok(d) => d,
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            };
            self.dev = Some(d);
            if i + 1 < n && self.read_settings_tries(PROBE_TRIES).is_err() {
                self.dev = None;
                continue;
            }
            self.present = (dongle, cable);
            cx.update(|s| {
                s.connected = true;
                s.responding = false;
                s.cable = cable;
                s.mode = Some(if is_dongle { MODE_DONGLE } else { MODE_CABLE }.into());
                s.error = None;
            });
            return Connect::Ok;
        }
        match last_err {
            Some(e) => cx.update(|s| s.error = Some(format!("gagal membuka device: {e}"))),
            None => cx.update(|s| s.error = Some("mouse tidak merespon".into())),
        }
        Connect::Failed
    }

    fn is_open(&self) -> bool {
        self.dev.is_some()
    }

    fn release(&mut self) {
        self.dev = None;
        self.notified = None;
        self.last_block = None;
        self.last_buttons = None;
        self.saved.clear();
        self.bat_note = None;
        self.dock_charging = false;
    }

    fn plug_changed(&mut self) -> bool {
        Self::presence(&self.scan()) != self.present
    }

    /// Hub `readAll` order: HELLO (battery, errors ignored), RD_SET, FW, buttons (only the active profile's).
    fn read_all(&mut self, cx: &Ctx) {
        let m = self.model;
        let bat = self.hello(cx, REPLY_TIMEOUT);
        let set = self.read_settings();
        // a mouse silent to both is not asked for more: that would only hold up the next try
        let heard = set.is_ok() || bat.is_some();
        let fw = if heard { self.request(&m.req_firmware(), |_| true).ok().map(|r| m.parse_firmware(&r)) } else { None };
        // only when the settings were answered: a silent mouse is not asked three more times
        let active = set.as_ref().ok().and_then(|(b, _)| m.active_profile(b));
        let buttons = active.and_then(|p| self.read_buttons(p).ok()).map(|b| m.shown_buttons(&b));
        cx.update(|s| {
            if fw.is_some() {
                s.firmware = fw;
            }
            if bat.is_some() {
                s.battery = bat;
            }
            match set {
                Ok((block, set)) => {
                    let profile = m.shown_profile(&block);
                    // an unanswered read keeps the buttons shown, unless they are another profile's
                    if buttons.is_some() || profile != s.profile {
                        s.buttons = buttons;
                    }
                    s.profile = profile;
                    s.settings = Some(set);
                    s.responding = true;
                    s.error = None;
                }
                Err(e) => {
                    s.responding = false;
                    s.error = Some(format!("baca setting gagal: {e}"));
                }
            }
        });
        self.emit_stage(cx);
    }

    /// Battery / wake-up tick: one short HELLO.
    fn read_battery(&mut self, cx: &Ctx) -> Option<Battery> {
        self.hello(cx, QUICK_TIMEOUT)
    }

    fn pump(&mut self, cx: &Ctx) {
        let mut buf = [0u8; 65];
        for _ in 0..MAX_DRAIN {
            let Some(dev) = self.dev.as_mut() else { return };
            match dev.read_timeout(&mut buf, 0) {
                Ok(0) => break,
                Ok(n) => {
                    let r = strip(&buf[..n]).to_vec();
                    self.note(&r);
                }
                Err(e) => return self.drop_device(cx, format!("koneksi terputus: {e}")),
            }
        }
        self.emit_stage(cx);
    }

    /// What the mouse holds now: a change is built on it, so what the user did not touch is not written back from an
    /// older reading in the window. On another profile than the one shown: an error, and everything is read again.
    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let (_, cur) = self.fresh_block(cx)?;
        // a DPI-button press noted before this reply is older than it
        self.notified = self.notified.map(|_| cur.active_stage);
        cx.update(|s| {
            s.settings = Some(cur.clone());
            s.responding = true;
            s.error = None;
        });
        self.emit_stage(cx);
        Ok(Some(cur))
    }

    /// Hub `writeAll` without buttons/macros: fresh RD_SET, WR_SET with the patched block, 50 ms, DPI_LIVE, 30 ms,
    /// RATE, 50 ms; then read back.
    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let m = self.model;
        let (block, cur) = self.fresh_block(cx)?;
        check_settings(m.caps, m.caps.dpi_max, &for_check(&new, m.caps), &cur)?;
        let want = m.patch(&block, &new)?;
        // belt and braces: nothing outside the setting fields may differ from what the mouse sent
        // (`send` checks it again against the last block read)
        if !m.only_fields_changed(&block, &want) {
            return Err("blok setting berubah di luar field yang dikenal".into());
        }
        let steps = write_steps(m, &want);
        for (f, wait) in steps {
            if let Err(e) = self.send(&f) {
                self.drop_device(cx, format!("koneksi terputus: {e}"));
                return Err(format!("tulis setting gagal: {e}"));
            }
            sleep(Duration::from_millis(wait));
        }
        let (_, after) = self.read_settings().map_err(|e| format!("read-back gagal: {e}"))?;
        let ok = m.parse(&want).is_ok_and(|w| w == after);
        cx.update(|s| {
            s.settings = Some(after);
            s.responding = true;
            s.error = None;
        });
        self.emit_stage(cx);
        if ok {
            Ok(())
        } else {
            Err("read-back tidak cocok dengan yang ditulis".into())
        }
    }

    /// The active profile's table only (the Hub writes all five): fresh read, WR_BTN, 30 ms, read back. When that
    /// does not give what was written, the old table is written back.
    fn apply_buttons(&mut self, cx: &Ctx, new: [Button; 8]) -> Result<(), String> {
        let m = self.model;
        let (block, _) = self.fresh_block(cx)?;
        let profile = m.active_profile(&block).ok_or("Profil aktif mouse tidak dikenal.")?;
        let cur = self.read_buttons(profile).map_err(|e| format!("baca tombol gagal: {e}"))?;
        let want = m.patch_buttons(&cur, &new)?;
        let mut now = Some(cur.clone());
        let mut res = Ok(());
        if want != cur {
            self.backup(&block)?;
            match self.write_buttons(profile, &cur, &want) {
                Ok(after) if after == want => now = Some(after),
                first => {
                    now = self.write_buttons(profile, &cur, &cur).ok().or(first.as_ref().ok().cloned());
                    res = Err(first.err().unwrap_or("read-back tidak cocok dengan yang ditulis".into()));
                }
            }
        }
        cx.update(|s| {
            if let Some(b) = &now {
                s.buttons = Some(m.shown_buttons(b));
            }
            s.error = None;
        });
        self.emit_stage(cx);
        res
    }

    /// The Hub's `writeMacros`: the whole pool in chunks, 30 ms after each, then the commit. The Hub waits for no answer;
    /// a mouse that gives one (the Spirit, on the same chip, does) gets a lost frame again (`protocol::send_macro`). The
    /// pool cannot be read back; a settings read before and after shows that the mouse was listening.
    fn upload_macro(&mut self, cx: &Ctx, slots: &[Option<Macro>], _keep: &[u8]) -> Result<(), String> {
        let slots: Vec<_> = slots.iter().map(|m| m.as_ref().map(|m| m.events.clone()).unwrap_or_default()).collect();
        let (pool, used) = protocol::build_macro_pool(&slots)?;
        self.fresh_block(cx)?;
        let sent = protocol::send_macro(&protocol::req_macro_upload(&pool, used), false, |f, silent| {
            if let Err(e) = self.send(f) {
                self.drop_device(cx, format!("koneksi terputus: {e}"));
                return Err(format!("upload macro: {e}"));
            }
            let answered = !silent && self.reply(f, |_| true, MACRO_WAIT).is_ok();
            sleep(WRITE_PAUSE);
            Ok(answered)
        });
        let r = self.read_settings();
        self.emit_stage(cx);
        sent?;
        r.map(|_| ()).map_err(|e| format!("macro mungkin belum tersimpan, simpan lagi: {e}"))
    }

    /// The Hub's `activateProfile`: the block as read with both profile bytes set, 50 ms, then everything is read again.
    fn set_profile(&mut self, cx: &Ctx, n: u8) -> Result<(), String> {
        let m = self.model;
        if !(1..=m.caps.onboard.profiles).contains(&n) {
            return Err("Mouse ini tidak punya profil onboard.".into());
        }
        let (block, _) = self.read_settings().map_err(|e| format!("baca setting gagal: {e}"))?;
        let mut sent = Ok(());
        if m.shown_profile(&block) != Some(n) {
            self.backup(&block)?;
            self.switching = Some(n - 1);
            sent = self.send(&m.req_write(&Model::profile_block(&block, n - 1)));
            self.switching = None;
            sleep(Duration::from_millis(50));
        }
        let now = self.read_settings().map(|(b, _)| m.shown_profile(&b));
        self.read_all(cx);
        sent.map_err(|e| format!("ganti profil gagal: {e}"))?;
        match now {
            Ok(Some(p)) if p == n => Ok(()),
            Ok(Some(p)) => Err(format!("Mouse tetap di profil {p}.")),
            _ => Err("Mouse tidak mengonfirmasi ganti profil.".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{MacroEvent, MacroKind};

    /// A NOVA or ATLAS in memory: one settings block and button table per profile.
    pub struct Sim {
        model: &'static Model,
        blocks: Vec<[u8; 60]>,
        /// 10 records per profile (the NOVA is written that many).
        buttons: Vec<Vec<Button>>,
        active: usize,
        pub reply: Option<Frame>,
        pub dir: std::path::PathBuf,
        writes: Vec<Frame>,
        /// The next button write is stored wrong.
        garble: bool,
        /// Stops answering after this many writes.
        writes_left: usize,
    }

    impl Sim {
        fn new(model: &'static Model) -> Sim {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("wisp-yjx-{}-{n}", std::process::id()));
            let b = block(if model.magic == NOVA.magic { NOVA_BLOCK } else { ATLAS_BLOCK });
            let mut t = model.buttons.to_vec();
            t.resize(10, [0; 4]);
            let n = model.profiles() as usize;
            let mut blocks = vec![b; n];
            if n > 1 {
                blocks[1][B_STAGE] = 4; // profile 2 is on another stage
                t[1] = [0xFF; 4]; // a record still blank from the factory
            }
            Sim { model, blocks, buttons: vec![t; n], active: 0, reply: None, dir, writes: vec![], garble: false, writes_left: usize::MAX }
        }

        pub fn take(&mut self, f: &Frame) -> Result<(), String> {
            self.reply = None;
            let mut data = [0u8; 60];
            let profiles = self.model.caps.onboard.profiles > 0;
            let write = [WR_SET, WR_BTN, BULK_WR, COMMIT, DPI_LIVE, RATE].contains(&f[1]);
            if write {
                self.writes.push(*f);
                self.writes_left = self.writes_left.saturating_sub(1);
            }
            if self.writes_left == 0 {
                return Ok(());
            }
            let mut ck = self.model.ck_len;
            match f[1] {
                RD_SET => {
                    data = self.blocks[self.active];
                    if profiles {
                        (data[B_PROFILE], data[B_ACTIVE]) = (self.active as u8, self.active as u8);
                    }
                }
                WR_SET if profiles && f[4 + B_ACTIVE] as usize != self.active => {
                    self.active = f[4 + B_ACTIVE] as usize; // that profile keeps its own settings
                }
                WR_SET => self.blocks[self.active].copy_from_slice(&f[4..]),
                RD_BTN => {
                    (data[0], data[3]) = (BTN_MAGIC, f[7]);
                    data[4..44].copy_from_slice(self.buttons[f[7] as usize].as_flattened());
                    ck = BTN_CK;
                }
                WR_BTN => {
                    let t = &mut self.buttons[f[7] as usize];
                    for (i, b) in t.iter_mut().enumerate() {
                        *b = record(f, i);
                    }
                    if std::mem::take(&mut self.garble) {
                        t[2] = [1, 2, 3, 4];
                    }
                }
                HELLO => data[4] = 80,
                _ => {}
            }
            if [BULK_WR, COMMIT].contains(&f[1]) {
                let mut r = *f;
                r[0] = 0xAA;
                self.reply = Some(r);
            }
            if !write {
                let mut r = [0u8; LEN];
                (r[0], r[1], r[2]) = (0xAA, f[1], READ);
                r[4..].copy_from_slice(&data);
                r[3] = sum(&r[4..4 + ck]);
                self.reply = Some(r);
            }
            Ok(())
        }
    }

    fn sim(m: &'static Model) -> (Yjx, Ctx) {
        let cx = Ctx { shared: std::sync::Arc::new(std::sync::Mutex::new(crate::device::State::default())), on_event: Box::new(|_, _| {}) };
        let mut d = Yjx::new(m);
        d.sim = Some(Sim::new(m));
        d.read_all(&cx);
        (d, cx)
    }


    fn hex(f: &[u8]) -> String {
        let mut n = f.len();
        while n > 4 && f[n - 1] == 0 {
            n -= 1;
        }
        f[..n].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(" ")
    }
    fn bytes(s: &str) -> Vec<u8> {
        s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect()
    }
    fn block(s: &str) -> [u8; 60] {
        bytes(s).try_into().unwrap()
    }

    // Test blocks built from the Hub's layout and defaults: NOVA getDefaults dpi [800,1600,2400,3200,5000,12000],
    // stage 3, colours p_, debounce 8, sleep 6, with odd values in the unknown bytes (1, 46, 49, 50, 59);
    // ATLAS vy dpi [1200,2400,3200,4800,6400,12000], stage 1, colours vv, debounce 10, sleep 5, LOD 1,
    // ripple/angle snap off (2), odd values in 5, 40, 50, 51, 59.
    const NOVA_BLOCK: &str = "2E 01 00 00 00 00 04 06 03 20 03 40 06 60 09 80 0C 88 13 E0 2E FF FF 00 FF 00 00 00 FF 00 00 00 FF 00 FF FF 80 00 80 00 00 00 00 00 00 00 11 08 06 01 77 00 00 00 00 00 00 00 00 5A";
    const ATLAS_BLOCK: &str = "38 00 00 00 00 02 04 06 01 B0 04 60 09 80 0C C0 12 00 19 E0 2E FF 3B 30 34 C7 59 34 51 FF B8 A4 00 AF 52 DE 30 B0 C7 00 09 00 00 00 05 01 01 0A 02 02 33 44 00 00 00 00 00 00 00 5A";

    /// Frames byte for byte as the Hub builds them, recomputed with a Python transcription of
    /// `h_`/`m_` (NOVA, 50-byte checksum) and `bv`/`yv` (ATLAS, 51-byte checksum).
    #[test]
    fn frames_match_hub() {
        // readAll: `request(l_.HELLO,u_.READ,[46])`, `request(l_.RD_SET,u_.READ,[46],...)`, `request(l_.FW,u_.PLAIN)`
        assert_eq!(hex(&NOVA.req_hello()), "55 30 A5 2E 2E");
        assert_eq!(hex(&NOVA.req_settings()), "55 0E A5 2E 2E");
        assert_eq!(hex(&NOVA.req_firmware()), "55 03 00 00");
        // ... `[56]` on the ATLAS
        assert_eq!(hex(&ATLAS.req_hello()), "55 30 A5 38 38");
        assert_eq!(hex(&ATLAS.req_settings()), "55 0E A5 38 38");
        assert_eq!(hex(&ATLAS.req_firmware()), "55 03 00 00");
        for m in [&NOVA, &ATLAS] {
            // sendDpiLive / RATE: `[3,0,0,0,0,0,e.activeStage,t&255,t>>8&255]`, `[3,0,0,0,0,0,e.rateIdx]`
            assert_eq!(hex(&m.req_dpi_live(2, 1600)), "55 22 AE 4B 03 00 00 00 00 00 02 40 06");
            assert_eq!(hex(&m.req_dpi_live(1, 1200)), "55 22 AE B8 03 00 00 00 00 00 01 B0 04");
            assert_eq!(hex(&m.req_rate(4)), "55 23 AE 07 03 00 00 00 00 00 04");
            assert_eq!(hex(&m.req_rate(1)), "55 23 AE 04 03 00 00 00 00 00 01");
        }
        // WR_SET: NOVA sums block[0..50) (byte 50 = 0x77 not included), ATLAS block[0..51)
        assert_eq!(NOVA.req_write(&block(NOVA_BLOCK))[3], 0x5C);
        assert_eq!(ATLAS.req_write(&block(ATLAS_BLOCK))[3], 0x5C);
        let mut b = block(NOVA_BLOCK);
        b[50] = 0;
        assert_eq!(NOVA.req_write(&b)[3], 0x5C, "byte 50 is outside the NOVA checksum");
        let mut b = block(ATLAS_BLOCK);
        b[50] = 0;
        assert_eq!(ATLAS.req_write(&b)[3], 0x5C - 0x33, "byte 50 is inside the ATLAS checksum");
    }

    #[test]
    fn whitelist() {
        for m in [&NOVA, &ATLAS] {
            assert!(m.allowed(&m.req_hello()) && m.allowed(&m.req_settings()) && m.allowed(&m.req_firmware()));
            assert!(m.allowed(&m.req_rate(1)) && m.allowed(&m.req_rate(4)) && m.allowed(&m.req_dpi_live(6, 12000)));
            // never: lighting, anything unknown, or a known command in another shape (with a correct checksum)
            for (cmd, typ) in [(0x08, READ), (0x09, READ), (0x08, WRITE), (0x09, WRITE), (0x0D, PLAIN), (0x10, READ), (0x21, READ), (0x01, PLAIN), (0x0F, READ), (0x30, WRITE)] {
                assert!(!m.allowed(&m.frame(cmd, typ, &[m.magic])), "{} {cmd:02X}/{typ:02X}", m.caps.id);
            }
            // no rate code outside 1..4 (no 2000/4000/8000 Hz on these mice)
            for idx in [0, 5, 6, 7, 64] {
                assert!(!m.allowed(&m.req_rate(idx)));
            }
            // DPI_LIVE: stage 1..6, DPI in the mouse's range
            assert!(!m.allowed(&m.req_dpi_live(0, 1600)) && !m.allowed(&m.req_dpi_live(7, 1600)));
            assert!(!m.allowed(&m.req_dpi_live(1, 12100)) && !m.allowed(&m.req_dpi_live(1, 1650)));
            // a broken checksum
            let mut bad = m.req_settings();
            bad[3] ^= 1;
            assert!(!m.allowed(&bad));
        }
        // the other mouse's magic / checksum length is refused
        assert!(!NOVA.allowed(&ATLAS.req_settings()) && !ATLAS.allowed(&NOVA.req_hello()));
        assert!(NOVA.allowed(&NOVA.req_write(&block(NOVA_BLOCK))));
        assert!(!ATLAS.allowed(&NOVA.req_write(&block(NOVA_BLOCK))));
        let mut f = ATLAS.req_write(&block(ATLAS_BLOCK));
        assert!(ATLAS.allowed(&f));
        f[3] = sum(&f[4..54]); // NOVA-style 50-byte checksum on an ATLAS frame
        assert!(!ATLAS.allowed(&f));
        // WR_SET: count must stay 6, DPI in range (ATLAS 100.., NOVA 200..)
        let mut b = block(NOVA_BLOCK);
        b[B_COUNT] = 5;
        assert!(!NOVA.allowed(&NOVA.req_write(&b)));
        let mut b = block(ATLAS_BLOCK);
        b[B_DPI..B_DPI + 2].copy_from_slice(&100u16.to_le_bytes());
        assert!(ATLAS.allowed(&ATLAS.req_write(&b)));
        b[0] = NOVA.magic;
        assert!(!NOVA.allowed(&NOVA.req_write(&b)), "100 DPI is below the NOVA's 200");
    }

    fn reply(m: &Model, b: &[u8; 60]) -> Vec<u8> {
        let mut r = vec![0xAA, RD_SET, READ, 0];
        r.extend_from_slice(b);
        r[3] = sum(&r[4..4 + m.ck_len]);
        r
    }

    #[test]
    fn settings_replies() {
        let r = reply(&NOVA, &block(NOVA_BLOCK));
        assert_eq!(r[3], 0x5C);
        let b = NOVA.settings_block(&r).unwrap();
        let s = NOVA.parse(&b).unwrap();
        assert_eq!((s.rate_idx, s.dpi_count, s.active_stage, s.debounce_ms, s.scroll_reversed), (4, 6, 3, 8, false));
        assert_eq!(s.dpi, crate::protocol::stages([800, 1600, 2400, 3200, 5000, 12000]));
        assert_eq!(s.extras.get("sleep"), Some(&6));
        // wrong checksum length / magic / placeholder block are refused
        assert!(ATLAS.settings_block(&r).is_err());
        let mut bad = r.clone();
        bad[3] ^= 1;
        assert!(NOVA.settings_block(&bad).is_err());
        let mut ff = block(NOVA_BLOCK);
        ff[B_DPI..B_DPI + 12].fill(0xFF);
        assert!(NOVA.parse(&ff).is_err());

        let b = ATLAS.settings_block(&reply(&ATLAS, &block(ATLAS_BLOCK))).unwrap();
        let s = ATLAS.parse(&b).unwrap();
        assert_eq!((s.rate_idx, s.active_stage, s.debounce_ms, s.scroll_reversed), (4, 1, 10, false));
        assert_eq!(s.dpi, crate::protocol::stages([1200, 2400, 3200, 4800, 6400, 12000]));
        let ex: Vec<(&str, u16)> = s.extras.iter().map(|(k, v)| (k.as_str(), *v)).collect();
        assert_eq!(ex, vec![("angle_snap", 2), ("lod", 1), ("ripple", 2), ("sleep", 5)]);
        // Hub read rules: ripple 0 = off, anything but 0/2 = on; LOD anything but 2 = 1 mm
        let mut b2 = b;
        b2[48] = 0;
        b2[49] = 7;
        b2[45] = 0;
        let s2 = ATLAS.parse(&b2).unwrap();
        assert_eq!((s2.extras["ripple"], s2.extras["angle_snap"], s2.extras["lod"]), (2, 1, 1));
        // a sleep value that is not one of the options is left out (nothing selected, nothing written)
        b2[44] = 7;
        assert!(!ATLAS.parse(&b2).unwrap().extras.contains_key("sleep"));
    }

    #[test]
    fn read_modify_write_nova() {
        let b = block(NOVA_BLOCK);
        let s = NOVA.parse(&b).unwrap();
        assert_eq!(NOVA.patch(&b, &s).unwrap(), b, "unchanged settings change nothing");
        // stage 2 -> 1700, sleep 3 min, scroll reversed: C_ writes exactly these bytes
        let mut n = s.clone();
        n.dpi[1] = 1700;
        n.extras.insert("sleep".into(), 18);
        n.scroll_reversed = true;
        let w = NOVA.patch(&b, &n).unwrap();
        assert_eq!(
            hex(&NOVA.req_write(&w)),
            "55 0F AE CD 2E 01 00 00 00 00 04 06 03 20 03 A4 06 60 09 80 0C 88 13 E0 2E FF FF 00 FF 00 00 00 FF 00 00 00 FF 00 FF FF 80 00 80 00 00 00 00 00 01 00 11 08 12 01 77 00 00 00 00 00 00 00 00 5A"
        );
        assert!(NOVA.allowed(&NOVA.req_write(&w)));
        assert_eq!(NOVA.parse(&w).unwrap(), n);
        // only setting fields differ; sensor (46) and the other unknown bytes are untouched
        let f = NOVA.fields();
        assert!((0..60).all(|i| w[i] == b[i] || f.contains(&i)));
        assert!(!f.contains(&46) && !f.contains(&45) && !f.contains(&B_DEBOUNCE));
        // debounce is not changed from here
        let mut d = s.clone();
        d.debounce_ms = 4;
        assert!(NOVA.patch(&b, &d).is_err());
        // rate and stage
        let mut r = s.clone();
        r.rate_idx = 2;
        r.active_stage = 1;
        let w = NOVA.patch(&b, &r).unwrap();
        assert_eq!((w[B_RATE], w[B_STAGE]), (2, 1));
    }

    #[test]
    fn read_modify_write_atlas() {
        let b = block(ATLAS_BLOCK);
        let s = ATLAS.parse(&b).unwrap();
        assert_eq!(ATLAS.patch(&b, &s).unwrap(), b);
        // LOD 2 mm (mirrored), ripple on, angle snap on, sleep off, 250 Hz: Ov writes exactly these bytes
        let mut n = s.clone();
        n.extras.insert("lod".into(), 2);
        n.extras.insert("ripple".into(), 1);
        n.extras.insert("angle_snap".into(), 1);
        n.extras.insert("sleep".into(), 0);
        n.rate_idx = 2;
        let w = ATLAS.patch(&b, &n).unwrap();
        assert_eq!(
            hex(&ATLAS.req_write(&w)),
            "55 0F AE 55 38 00 00 00 00 02 02 06 01 B0 04 60 09 80 0C C0 12 00 19 E0 2E FF 3B 30 34 C7 59 34 51 FF B8 A4 00 AF 52 DE 30 B0 C7 00 09 00 00 00 00 02 02 0A 01 01 33 44 00 00 00 00 00 00 00 5A"
        );
        assert!(ATLAS.allowed(&ATLAS.req_write(&w)));
        assert_eq!(ATLAS.parse(&w).unwrap(), n);
        // back off again: ripple off is written as 2 (`e.ripple?1:2`)
        let mut off = n.clone();
        off.extras.insert("ripple".into(), 2);
        assert_eq!(ATLAS.patch(&w, &off).unwrap()[48], 2);
        // no scroll direction on the ATLAS (byte 44 is its sleep timer)
        let mut sc = s.clone();
        sc.scroll_reversed = true;
        assert!(ATLAS.patch(&b, &sc).is_err());
        let f = ATLAS.fields();
        assert!((0..60).all(|i| w[i] == b[i] || f.contains(&i)));
        assert!(!f.contains(&B_DEBOUNCE) && !f.contains(&3) && !f.contains(&4), "profile bytes are never touched");
    }

    /// The send path refuses a WR_SET that is not the last block read with only setting fields changed
    /// (checked before the device is touched, so no device is needed here).
    #[test]
    fn send_guards_settings_writes() {
        let b = block(ATLAS_BLOCK);
        let mut d = Yjx::new(&ATLAS);
        let mut n = ATLAS.parse(&b).unwrap();
        n.extras.insert("lod".into(), 2);
        let w = ATLAS.patch(&b, &n).unwrap();
        // nothing read yet: refused
        assert!(d.send(&ATLAS.req_write(&w)).unwrap_err().contains("di luar field"));
        d.last_block = Some(b);
        // setting fields only: passes the guards (then fails only because no device is open)
        assert_eq!(d.send(&ATLAS.req_write(&w)).unwrap_err(), "device belum dibuka");
        // profile bytes 3/4 (activateProfile) or the debounce byte: refused
        for i in [3, 4, B_DEBOUNCE, 50] {
            let mut x = w;
            x[i] ^= 1;
            assert!(ATLAS.allowed(&ATLAS.req_write(&x)), "the static whitelist alone would pass byte {i}");
            assert!(d.send(&ATLAS.req_write(&x)).unwrap_err().contains("di luar field"), "byte {i}");
        }
        // reads are not affected by the block guard
        assert_eq!(d.send(&ATLAS.req_settings()).unwrap_err(), "device belum dibuka");
    }

    #[test]
    fn check_settings_with_caps() {
        let b = block(ATLAS_BLOCK);
        let cur = ATLAS.parse(&b).unwrap();
        let mut n = cur.clone();
        n.dpi[0] = 100;
        assert!(check_settings(&CAPS_ATLAS, 12000, &n, &cur).is_ok());
        assert!(check_settings(&CAPS_NOVA, 12000, &n, &cur).is_err(), "NOVA starts at 200");
        n.extras.insert("ripple".into(), 0);
        assert!(check_settings(&CAPS_ATLAS, 12000, &n, &cur).is_err(), "0 is not a wire value for ripple");
        let mut r = cur.clone();
        r.rate_idx = 5;
        assert!(check_settings(&CAPS_ATLAS, 12000, &r, &cur).is_err());
        assert!(!CAPS_NOVA.rates_hz.iter().any(|&hz| hz > 1000) && !CAPS_ATLAS.rates_hz.iter().any(|&hz| hz > 1000));
    }

    #[test]
    fn notifications_battery_firmware() {
        // `Id(t,6)`: AA FA, [8]=0x10, stage [9] 1..6
        let mut r = [0u8; LEN];
        r[0] = 0xAA;
        r[1] = NOTIFY;
        r[8] = 0x10;
        r[9] = 2;
        assert_eq!(parse_notify(&r), Some(2));
        r[9] = 7;
        assert_eq!(parse_notify(&r), None);
        r[9] = 2;
        r[8] = 0xD0;
        assert_eq!(parse_notify(&r), None);
        assert_eq!(strip(&[0; 65]).len(), 64);

        // HELLO reply: percent [8], charging [9]==1; 0 or >100 = unknown
        let mut h = [0u8; LEN];
        h[0] = 0xAA;
        h[1] = HELLO;
        h[8] = 57;
        h[9] = 1;
        assert_eq!(NOVA.parse_battery(&h), Some(Battery { percent: Some(57), charging: true, ..Battery::now() }));
        h[8] = 0;
        assert_eq!(ATLAS.parse_battery(&h).unwrap().percent, None);
        h[1] = RD_SET;
        assert_eq!(NOVA.parse_battery(&h), None);

        // FW reply as the Hub demo shows it: name `YJX.co.mouse`, mouse `322`, receiver `271`
        let mut f = vec![0xAA, FW, 0, 0, 0, 0, 0, 0];
        f.extend_from_slice(b"YJX.co.mouse271322");
        f.resize(LEN, 0);
        let fw = ATLAS.parse_firmware(&f);
        assert_eq!((fw.name.as_str(), fw.receiver.as_str(), fw.mouse.as_str()), ("YJX.co.mouse", "271", "322"));
        assert_eq!((fw.model.as_str(), fw.max_dpi), ("ATLAS Lite", 12000));
    }

    /// Audit B (yjx 286-306, 698): a stored DPI outside caps (ATLAS reads 50..50000, caps 100..12000 by 100) is shown
    /// as KEEP, goes back unchanged, and does not block other settings; it never goes out as a new value or in DPI_LIVE.
    #[test]
    fn stored_dpi_outside_caps_is_kept() {
        let mut b = block(ATLAS_BLOCK);
        b[B_DPI..B_DPI + 2].copy_from_slice(&50u16.to_le_bytes()); // stage 1 (active) = 50, below caps
        b[B_DPI + 2..B_DPI + 4].copy_from_slice(&12050u16.to_le_bytes()); // stage 2 = 12050, off the 100 grid / above
        let cur = ATLAS.parse(&b).unwrap();
        assert_eq!(cur.dpi, crate::protocol::stages([KEEP_DPI, KEEP_DPI, 3200, 4800, 6400, 12000]));
        // check_settings refuses 0 itself; for_check stands in for it
        assert!(check_settings(&CAPS_ATLAS, 12000, &cur, &cur).is_err());
        assert!(check_settings(&CAPS_ATLAS, 12000, &for_check(&cur, &CAPS_ATLAS), &cur).is_ok());
        // a rate change with both kept: the block changes only at the rate byte
        let mut n = cur.clone();
        n.rate_idx = 2;
        let w = ATLAS.patch(&b, &n).unwrap();
        assert_eq!((dpi_at(&w, 0), dpi_at(&w, 1), w[B_RATE]), (50, 12050, 2));
        let f = ATLAS.req_write(&w);
        assert!(!ATLAS.allowed(&f), "the static whitelist alone refuses the out-of-caps values");
        assert!(ATLAS.allowed_with(&f, Some(&b)), "kept as read in this apply: allowed");
        // the same values as NEW values (block read had something else) are refused
        assert!(!ATLAS.allowed_with(&f, Some(&block(ATLAS_BLOCK))));
        // the send path takes it against the last block (then fails only because no device is open)
        let mut d = Yjx::new(&ATLAS);
        d.last_block = Some(b);
        assert_eq!(d.send(&f).unwrap_err(), "device belum dibuka");
        // no DPI_LIVE for a kept active stage; WR_SET and RATE still go out
        let steps = write_steps(&ATLAS, &w);
        assert_eq!(steps.iter().map(|(f, _)| f[1]).collect::<Vec<_>>(), vec![WR_SET, RATE]);
        // the user sets stage 1 to a real value: written, and DPI_LIVE carries it
        n.dpi[0] = 800;
        let w = ATLAS.patch(&b, &n).unwrap();
        assert_eq!((dpi_at(&w, 0), dpi_at(&w, 1)), (800, 12050));
        let steps = write_steps(&ATLAS, &w);
        assert_eq!(steps.iter().map(|(f, _)| f[1]).collect::<Vec<_>>(), vec![WR_SET, DPI_LIVE, RATE]);
        assert_eq!(steps[1].0, ATLAS.req_dpi_live(1, 800));
        assert!(steps.iter().all(|(f, _)| ATLAS.allowed_with(f, Some(&b))));
        // a value outside caps typed in is refused by patch (and by check_settings before it)
        n.dpi[0] = 150;
        assert!(ATLAS.patch(&b, &n).is_err());
        // a normal block: steps are the Hub's three frames, unchanged
        let nb = block(NOVA_BLOCK);
        let steps = write_steps(&NOVA, &nb);
        assert_eq!(steps.iter().map(|(f, w)| (f[1], *w)).collect::<Vec<_>>(), vec![(WR_SET, 50), (DPI_LIVE, 30), (RATE, 50)]);
        assert_eq!(steps[1].0, NOVA.req_dpi_live(3, 2400));
    }

    /// Audit B (yjx 382-387, 560-566): the D0 battery note is handled, an unknown HELLO level keeps the last known
    /// one with its charging flag, and the Spirit's cable smoothing applies.
    #[test]
    fn battery_notes_and_unknown_level() {
        let bat = |p: Option<u8>, c: bool| Battery { percent: p, charging: c, ..Battery::now() };
        // the note as captured on the Spirit (same chip): dock on, 79 %
        let note = bytes("aa fa a5 58 38 00 00 00 d0 4f 01");
        assert_eq!(parse_battery_note(&note), Some(bat(Some(79), true)));
        assert_eq!(parse_notify(&note), None, "not a stage note");
        let mut d = Yjx::new(&NOVA);
        d.note(&note);
        assert!(d.dock_charging && d.bat_note == Some(bat(Some(79), true)));
        let mut off = note.clone();
        off[10] = 0;
        d.note(&off);
        assert!(!d.dock_charging);
        let mut zero = note.clone();
        zero[9] = 0;
        assert_eq!(parse_battery_note(&zero), None);
        // HELLO with an unknown level while charging: the last level stays, charging is kept
        assert_eq!(battery_shown(bat(None, true), false, false, false, Some(&bat(Some(60), false))), Some(bat(Some(60), true).old()));
        assert_eq!(battery_shown(bat(None, false), false, true, true, Some(&bat(Some(60), true))), Some(bat(Some(60), true).old()));
        assert_eq!(battery_shown(bat(None, false), true, false, false, None), Some(bat(None, true)), "dock flag kept");
        // unknown and nothing charging: dropped like the Hub does
        assert_eq!(battery_shown(bat(None, false), false, false, false, Some(&bat(Some(60), false))), None);
        // cable flat 100 keeps the last level (smooth_battery), a dongle 100 is real
        assert_eq!(battery_shown(bat(Some(100), false), false, true, true, Some(&bat(Some(70), true))), Some(bat(Some(70), true).old()));
        assert_eq!(battery_shown(bat(Some(100), false), false, true, false, Some(&bat(Some(97), true))), Some(bat(Some(100), true)));
        // dock flag ORed into an otherwise normal reading
        assert_eq!(battery_shown(bat(Some(55), false), true, false, false, None), Some(bat(Some(55), true)));
    }

    #[test]
    fn family_routing() {
        // product names route to the right driver (the Hub's match rules, in spirit::yjx_family)
        assert_eq!(yjx_family(VID_WIRED, "ATLAS Lite"), CAPS_ATLAS.id);
        assert_eq!(yjx_family(VID_DONGLE, "2.4G Wireless Mouse"), CAPS_NOVA.id);
        assert_eq!(yjx_family(VID_WIRED, "NOVA Ergo v2"), CAPS_NOVA.id);
        assert_ne!(yjx_family(VID_DONGLE, "USB Receiver"), CAPS_NOVA.id);
        assert_ne!(yjx_family(VID_DONGLE, "USB Receiver"), CAPS_ATLAS.id);
    }

    #[test]
    fn quick_probe_timing() {
        // the battery / wake-up probe and the connect probe stay short; settings keep the Hub's waits
        assert!(QUICK_TIMEOUT >= Duration::from_millis(300) && QUICK_TIMEOUT <= Duration::from_millis(500));
        assert_eq!((PROBE_TRIES, READ_TRIES, REPLY_TIMEOUT), (1, 2, Duration::from_millis(2000)));
    }

    #[test]
    fn prefers_collections_that_fit_the_frame() {
        let p = |s: &str, d: bool| (s.to_string(), d);
        let fits = |s: &str| s.ends_with("out65");
        // input-only collections are dropped when a writable one exists on that side; cable stays first
        let got = Yjx::prefer_fitting(vec![p("c-in", false), p("c-out65", false), p("d-in", true), p("d-out65", true)], fits);
        assert_eq!(got, vec![p("c-out65", false), p("d-out65", true)]);
        // a side with no fitting collection keeps what it has
        let got = Yjx::prefer_fitting(vec![p("c-out65", false), p("d-a", true), p("d-b", true)], fits);
        assert_eq!(got, vec![p("c-out65", false), p("d-a", true), p("d-b", true)]);
    }

    /// Every list entry of the Hub (`B_`, `qv`), copied from its source: each can be written, and nothing else is offered.
    #[test]
    fn button_choices_match_hub() {
        let nova = "20010000 20020000 20040000 20080000 20100000 00000000 21380100 2138FF00 F0010300 F0010100 F0010200 \
            30E90000 30EA0000 30E20000 30CD0000 30B70000 30B60000 30B50000 30830100 30230200 30270200 30260200 30250200 \
            30240200 302A0200 30210200 30920100 30940100 308A0100 306F0000 30700000";
        let nova_keys = "10011B00 10010600 10011900 10012D00 10011C00 10012E00 10012700 10010400 10011100 10011600 10011D00 \
            10011200 10011700 10011A00 10045000 10044F00 10082B00 10080700 10081700 10080400 10080800 10080C00 10080F00 \
            10080E00 10080500 10080A00 10081500 10081600 10081800 10081B00 10083700 10082E00 10092800 10032900 10012900 \
            10042B00 10043D00 10042900";
        let atlas = "20010000 20020000 20040000 20080000 20100000 00000000 21380100 2138FF00 F0010100 F0010200 F0010300 \
            30E90000 30EA0000 30E20000 30CD0000";
        let atlas_keys = "10084600 10080800";
        let list = |s: &str| -> Vec<Button> { s.split_whitespace().map(|w| u32::from_str_radix(w, 16).unwrap().to_be_bytes()).collect() };
        for (m, own, keys) in [(&NOVA, nova, nova_keys), (&ATLAS, atlas, atlas_keys)] {
            let mut got: Vec<Button> = m.caps.onboard.button_actions.iter().map(|a| a.code).collect();
            let mut want = list(own);
            assert!(want.iter().chain(&list(keys)).all(|&b| m.encode_button(1, b) == Some(b) && m.decode_button(1, b) == b));
            got.sort();
            want.sort();
            assert_eq!(got, want, "{}", m.caps.id);
            // not in the list: unknown media, mouse and DPI codes, keys the Hub has no name for
            let bad = [
                [0x30, 1, 0, 0], [0x20, 3, 0, 0], [0xF0, 1, 4, 0], [0x10, 16, 4, 0], [0x10, 1, 50, 0], [0x10, 0, 100, 0],
                [0x10, 0, 0, 0], [0x10, 1, 4, 1], [0xC0, 1, 2, 3], [0xFF; 4],
            ];
            for b in bad {
                assert_eq!(m.encode_button(1, b), None, "{b:02X?}");
            }
        }
        // the factory DPI record is only known where the Hub puts it
        assert_eq!(NOVA.encode_button(5, [0x21, 0x55, 0, 0]), Some([0x21, 0x55, 0, 0]));
        assert_eq!(NOVA.encode_button(1, [0x21, 0x55, 0, 0]), None);
    }

    /// Frames recomputed with a Python transcription of `h_`/`M_` and `bv`/`Iv`.
    #[test]
    fn button_frames_match_hub() {
        assert_eq!(hex(&NOVA.req_buttons(0)), "55 08 A5 20 20");
        assert_eq!(hex(&ATLAS.req_buttons(4)), "55 08 A5 24 20 00 00 04");
        assert_eq!(
            hex(&NOVA.req_write_buttons(0, NOVA.buttons)),
            "55 09 A5 07 20 00 00 00 20 01 00 00 20 02 00 00 20 04 00 00 20 08 00 00 20 10 00 00 21 55 00 00 21 38 01 00 21 38 FF 00 21 AA 00 00 21 61"
        );
        assert_eq!(
            hex(&ATLAS.req_write_buttons(4, ATLAS.buttons)),
            "55 09 A5 95 20 00 00 04 20 01 00 00 20 02 00 00 20 04 00 00 20 08 00 00 20 10 00 00 00 00 00 00 21 38 01 00 21 38 FF"
        );
        // right = macro 10 until the same key (wire 4), back = Ctrl+Win+Enter, forward = media player, DPI = cycle
        let mut b = DEFAULT_BUTTONS;
        (b[1], b[3], b[4], b[5]) = ([0x70, 9, 1, MACRO_MODE_TOGGLE], [0x10, 9, 40, 0], [0x30, 0x83, 1, 0], [0xF0, 1, 3, 0]);
        let w = NOVA.patch_buttons(NOVA.buttons, &b).unwrap();
        assert_eq!(
            hex(&NOVA.req_write_buttons(0, &w)),
            "55 09 A5 7D 20 00 00 00 20 01 00 00 70 09 00 04 20 04 00 00 10 09 28 00 30 83 01 00 F0 01 03 00 21 38 01 00 21 38 FF 00 21 AA 00 00 21 61"
        );
        assert_eq!(NOVA.shown_buttons(&w), b);
        // middle = macro 10 x255, back = macro 1 until any key, wheel up = volume, wheel down = Win+PrintScreen
        let mut b = ATLAS.shown_buttons(ATLAS.buttons);
        (b[2], b[3], b[6], b[7]) = ([0x70, 9, 255, 0], [0x70, 0, 1, MACRO_MODE_ANY], [0x30, 0xE9, 0, 0], [0x10, 8, 70, 0]);
        let w = ATLAS.patch_buttons(ATLAS.buttons, &b).unwrap();
        assert_eq!(
            hex(&ATLAS.req_write_buttons(2, &w)),
            "55 09 A5 F8 20 00 00 02 20 01 00 00 20 02 00 00 70 09 FF 00 70 00 01 03 20 10 00 00 00 00 00 00 30 E9 00 00 10 08 46"
        );
        assert_eq!(ATLAS.shown_buttons(&w), b);
        // activateProfile(4): bytes 3 and 4 of the block
        assert_eq!(
            hex(&ATLAS.req_write(&Model::profile_block(&block(ATLAS_BLOCK), 4))),
            "55 0F AE 64 38 00 00 04 04 02 04 06 01 B0 04 60 09 80 0C C0 12 00 19 E0 2E FF 3B 30 34 C7 59 34 51 FF B8 A4 00 AF 52 DE 30 B0 C7 00 09 00 00 00 05 01 01 0A 02 02 33 44 00 00 00 00 00 00 00 5A"
        );
    }

    #[test]
    fn macro_records() {
        let n = |b: Button| NOVA.encode_button(1, b);
        let a = |b: Button| ATLAS.encode_button(1, b);
        // `Y_(slot,mode)` = [112,slot,0,mode]; `Pf(slot,mode,count)` = [112,slot,count,mode]
        for (mode, wire) in [(0, 0), (2, 2), (3, 4), (4, 3)] {
            assert_eq!(n([0x70, 2, 1, mode]), Some([0x70, 2, 0, wire]));
        }
        for (count, mode, wire) in [(7, 0, 0), (1, 2, 2), (1, 4, 3)] {
            assert_eq!(a([0x70, 2, count, mode]), Some([0x70, 2, count, wire]));
        }
        // the ATLAS has no "until the same key", the NOVA no count; slots end at 10
        for bad in [[2, 1, 3], [2, 0, 0], [2, 2, 2], [10, 1, 0]] {
            assert_eq!(a([0x70, bad[0], bad[1], bad[2]]), None);
        }
        for bad in [[2, 2, 0], [2, 0, 0], [10, 1, 0], [2, 1, 1]] {
            assert_eq!(n([0x70, bad[0], bad[1], bad[2]]), None);
        }
        for m in [&NOVA, &ATLAS] {
            let o = &m.caps.onboard;
            assert!(o.macro_modes.iter().all(|&x| m.encode_button(1, [0x70, 9, 1, x]).is_some()) && o.macro_modes.len() == m.macro_modes.len());
            assert!(m.encode_button(1, [0x70, 0, o.macro_max_count, 0]).is_some());
        }
        // records the Hub does not make are shown as they are
        assert_eq!(NOVA.decode_button(1, [0x70, 2, 3, 0]), [RAW_BUTTON, 0x70, 2, 3]);
        assert_eq!(ATLAS.decode_button(1, [0x70, 2, 1, 4]), [RAW_BUTTON, 0x70, 2, 1]);
    }

    #[test]
    fn button_replies_and_guards() {
        let mut s = Sim::new(&ATLAS);
        s.take(&ATLAS.req_buttons(3)).unwrap();
        let r = s.reply.unwrap();
        assert_eq!(ATLAS.button_records(&r, 3).unwrap(), ATLAS.buttons, "FF FF FF FF is the default");
        assert!(ATLAS.button_records(&r, 2).is_err(), "another profile's table");
        let mut bad = r;
        bad[9] ^= 1;
        assert!(ATLAS.button_records(&bad, 3).is_err(), "checksum");
        assert!(ATLAS.allowed(&ATLAS.req_buttons(4)) && !ATLAS.allowed(&ATLAS.req_buttons(5)) && !NOVA.allowed(&NOVA.req_buttons(1)));

        // an unknown record stays; left and the hidden slot never change; a raw code is never written
        let mut cur = ATLAS.buttons.to_vec();
        (cur[2], cur[5]) = ([0x21, 0xAA, 0, 7], [9, 9, 9, 9]);
        let shown = ATLAS.shown_buttons(&cur);
        assert_eq!((shown[2], shown[5]), ([RAW_BUTTON, 0x21, 0xAA, 0], [RAW_BUTTON, 9, 9, 9]));
        let mut new = shown;
        new[1] = [0, 0, 0, 0];
        (new[0], new[3]) = (crate::driver::UNKNOWN_BUTTON, crate::driver::UNKNOWN_BUTTON); // not known: stays
        let want = ATLAS.patch_buttons(&cur, &new).unwrap();
        assert_eq!(want, [cur[0], [0, 0, 0, 0], cur[2], cur[3], cur[4], cur[5], cur[6], cur[7]]);
        for (i, b) in [(0, [0x20, 2, 0, 0]), (5, [0x20, 2, 0, 0]), (1, [RAW_BUTTON, 1, 2, 3])] {
            let mut x = shown;
            x[i] = b;
            assert!(ATLAS.patch_buttons(&cur, &x).is_err(), "{i}");
        }
        let mut x = NOVA.shown_buttons(NOVA.buttons);
        x[6] = [0, 0, 0, 0];
        assert!(NOVA.patch_buttons(NOVA.buttons, &x).is_err(), "no wheel on the NOVA");

        // the send path: nothing read, another profile, left changed, an unknown record
        let mut d = Yjx::new(&ATLAS);
        let f = ATLAS.req_write_buttons(1, &want);
        assert!(ATLAS.allowed(&f));
        assert!(d.send(&f).unwrap_err().contains("di luar field"));
        d.last_buttons = Some((0, cur.clone()));
        assert!(d.send(&f).unwrap_err().contains("di luar field"));
        d.last_buttons = Some((1, cur.clone()));
        assert_eq!(d.send(&f).unwrap_err(), "device belum dibuka");
        for (i, b) in [(0, [0, 0, 0, 0]), (5, [0, 0, 0, 0]), (3, [0x21, 0xAA, 0, 0])] {
            let mut x = want.clone();
            x[i] = b;
            assert!(d.send(&ATLAS.req_write_buttons(1, &x)).unwrap_err().contains("di luar field"), "{i}");
        }
        // the NOVA's constant records
        let mut f = NOVA.req_write_buttons(0, NOVA.buttons);
        assert!(NOVA.allowed(&f));
        f[41] = 0xAB;
        assert!(!NOVA.allowed(&f));
        // profile bytes only while switching, and then nothing else
        let b = block(ATLAS_BLOCK);
        d.last_block = Some(b);
        let sw = ATLAS.req_write(&Model::profile_block(&b, 3));
        assert!(d.send(&sw).unwrap_err().contains("di luar field"));
        d.switching = Some(3);
        assert_eq!(d.send(&sw).unwrap_err(), "device belum dibuka");
        let mut x = Model::profile_block(&b, 3);
        x[B_RATE] = 1;
        assert!(d.send(&ATLAS.req_write(&x)).unwrap_err().contains("di luar field"));
        d.switching = Some(5);
        assert!(d.send(&ATLAS.req_write(&Model::profile_block(&b, 5))).unwrap_err().contains("di luar field"), "five profiles");
    }

    #[test]
    fn simulated_atlas() {
        let (mut d, cx) = sim(&ATLAS);
        macro_rules! s { () => { d.sim.as_mut().unwrap() } }
        macro_rules! cmds { () => { std::mem::take(&mut s!().writes).iter().map(|f| f[1]).collect::<Vec<u8>>() } }
        let st = cx.state();
        assert_eq!((st.profile, st.settings.as_ref().unwrap().active_stage), (Some(1), 1));
        let mut b = st.buttons.unwrap();
        let mut stock = DEFAULT_BUTTONS;
        stock[5] = [0; 4];
        assert_eq!(b, stock);
        d.apply_buttons(&cx, b).unwrap();
        assert!(cmds!().is_empty(), "nothing to change, nothing written");

        b[3] = [0x70, 1, 3, 0];
        b[6] = [0x30, 0xE9, 0, 0];
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(cmds!(), [WR_BTN]);
        assert_eq!(cx.state().buttons, Some(b));
        assert_eq!((s!().buttons[0][3], s!().buttons[1][3]), ([0x70, 1, 3, 0], [0x20, 8, 0, 0]), "profile 1 only");
        // the original is on disk: settings and all five tables
        let dir = s!().dir.clone();
        let copies = || std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.path()).collect::<Vec<_>>();
        assert_eq!(copies().len(), 1);
        let j: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&copies()[0]).unwrap()).unwrap();
        assert_eq!(j["data"]["settings"].as_str().unwrap().len(), 120);
        assert_eq!(&j["data"]["buttons-1"].as_str().unwrap()[24..32], "20080000");
        assert!(j["data"]["buttons-5"].is_string());

        // a write the mouse stored wrong: the old table goes back
        s!().garble = true;
        let mut c = b;
        c[1] = [0, 0, 0, 0];
        assert!(d.apply_buttons(&cx, c).is_err());
        assert_eq!(cmds!(), [WR_BTN, WR_BTN]);
        assert_eq!(cx.state().buttons, Some(b));
        assert_eq!(s!().buttons[0][2], [0x20, 4, 0, 0]);
        assert_eq!(copies().len(), 1);

        // profile 2: one WR_SET, its own settings and buttons are read
        d.set_profile(&cx, 2).unwrap();
        assert_eq!(cmds!(), [WR_SET]);
        let st = cx.state();
        assert_eq!((st.profile, st.settings.unwrap().active_stage, st.buttons), (Some(2), 4, Some(stock)));
        d.set_profile(&cx, 2).unwrap();
        assert!(cmds!().is_empty(), "already there");
        assert!(d.set_profile(&cx, 6).is_err() && d.set_profile(&cx, 0).is_err());

        // the mouse moved to another profile: nothing is written, State follows
        s!().active = 0;
        assert_eq!(d.apply_buttons(&cx, stock).unwrap_err(), OTHER_PROFILE);
        assert_eq!((cx.state().profile, cx.state().buttons), (Some(1), Some(b)));
        s!().active = 1;
        let set = cx.state().settings.unwrap();
        assert_eq!(d.apply_settings(&cx, set).unwrap_err(), OTHER_PROFILE);
        s!().active = 0;
        assert_eq!(d.upload_macro(&cx, &[], &[]).unwrap_err(), OTHER_PROFILE);
        assert!(cmds!().is_empty());
        // settings still go out in the Hub's order, on the profile that is active
        let mut set = cx.state().settings.unwrap();
        set.rate_idx = 2;
        d.apply_settings(&cx, set).unwrap();
        assert_eq!(cmds!(), [WR_SET, DPI_LIVE, RATE]);
        assert_eq!((s!().blocks[0][B_RATE], s!().blocks[1][B_RATE]), (2, 4));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn simulated_nova() {
        let (mut d, cx) = sim(&NOVA);
        let mut b = cx.state().buttons.unwrap();
        assert_eq!((cx.state().profile, b), (None, DEFAULT_BUTTONS));
        b[5] = [0x70, 9, 1, MACRO_MODE_ANY];
        d.apply_buttons(&cx, b).unwrap();
        assert_eq!(cx.state().buttons, Some(b));
        let s = d.sim.as_ref().unwrap();
        assert_eq!(s.buttons[0][5..], [[0x70, 9, 0, 3], [0x21, 0x38, 1, 0], [0x21, 0x38, 0xFF, 0], [0x21, 0xAA, 0, 0], [0x21, 0x61, 0, 0]]);
        assert!(d.set_profile(&cx, 1).is_err());
        // scroll direction (byte 44)
        let mut set = cx.state().settings.unwrap();
        set.scroll_reversed = true;
        d.apply_settings(&cx, set).unwrap();
        let s = d.sim.as_ref().unwrap();
        assert_eq!(s.blocks[0][44], 1);
        assert!(cx.state().settings.unwrap().scroll_reversed);
        let _ = std::fs::remove_dir_all(&s.dir);
    }

    /// The user changes one setting while other software has changed others: those stay, and an answer that does not
    /// come or another profile writes nothing.
    #[test]
    fn one_field_change_keeps_the_rest() {
        for m in [&NOVA, &ATLAS] {
            let (mut d, cx) = sim(m);
            let window = cx.state().settings.unwrap();
            // other software: stage 1 DPI, polling, active stage
            let b = &mut d.sim.as_mut().unwrap().blocks[0];
            b[B_DPI..B_DPI + 2].copy_from_slice(&2500u16.to_le_bytes());
            (b[B_RATE], b[B_STAGE]) = (2, 5);
            d.notified = Some(3); // a press from before that
            let now = d.fresh_settings(&cx).unwrap().unwrap();
            assert_eq!((now.dpi[0], now.rate_idx, now.active_stage), (2500, 2, 5));
            assert_ne!((window.dpi[0], window.rate_idx, window.active_stage), (2500, 2, 5));
            assert_eq!((cx.state().settings.as_ref(), d.notified), (Some(&now), None));
            assert!(d.sim.as_ref().unwrap().writes.is_empty(), "only a read");
            let before = d.sim.as_ref().unwrap().blocks[0];
            // the user: DPI of stage 2
            let mut new = now.clone();
            new.dpi[1] = 3000;
            d.apply_settings(&cx, new.clone()).unwrap();
            let mut want = before;
            want[B_DPI + 2..B_DPI + 4].copy_from_slice(&3000u16.to_le_bytes());
            let s = d.sim.as_mut().unwrap();
            assert_eq!(s.blocks[0][5..], want[5..], "{}: only that DPI", m.caps.id);
            assert_eq!(cx.state().settings, Some(new));
            s.writes.clear();
            if m.caps.onboard.profiles > 0 {
                s.active = 1;
                assert_eq!(d.fresh_settings(&cx).unwrap_err(), OTHER_PROFILE);
                assert_eq!(cx.state().profile, Some(2));
            }
            let s = d.sim.as_mut().unwrap();
            assert!(s.writes.is_empty());
            s.writes_left = 0;
            assert!(d.fresh_settings(&cx).is_err(), "no answer: no made-up values");
        }
    }

    /// Slot 10 with 200 events is sent whole; more is refused before anything goes out.
    #[test]
    fn macro_upload() {
        let (mut d, cx) = sim(&NOVA);
        let event = |i| MacroEvent { kind: MacroKind::Key, code: 4, down: i % 2 == 0, delay: 255 };
        let mac = |n: usize| Some(Macro { name: "Uji".into(), events: (0..n).map(event).collect() });
        let mut slots = vec![None; 10];
        slots[9] = mac(200);
        d.upload_macro(&cx, &slots, &[]).unwrap();
        let w = std::mem::take(&mut d.sim.as_mut().unwrap().writes);
        // pool: 64 bytes of offsets, 9 empty markers, 200 events = 900 bytes -> 17 chunks and the commit
        assert_eq!(w.len(), 18);
        assert!(w[..17].iter().all(|f| f[1..4] == [BULK_WR, PLAIN, 0]));
        assert_eq!(hex(&w[17]), "55 10 A5 22");
        let pool: Vec<u8> = w[..17].iter().flat_map(|f| f[8..8 + f[4] as usize].to_vec()).collect();
        assert_eq!((pool.len(), &pool[18..20], &pool[896..]), (900, &[100u8, 0][..], &[255u8, 0, 0x82, 4][..]));
        assert_eq!(w[16][5..7], [0x80, 3], "offset 896");
        for bad in [vec![mac(201)], vec![mac(200); 6], vec![None; 11]] {
            assert!(d.upload_macro(&cx, &bad, &[]).is_err());
        }
        assert!(d.sim.as_ref().unwrap().writes.is_empty());
        // a mouse that went silent half way is reported
        d.sim.as_mut().unwrap().writes_left = 3;
        assert!(d.upload_macro(&cx, &slots, &[]).unwrap_err().contains("belum tersimpan"));
    }
}
