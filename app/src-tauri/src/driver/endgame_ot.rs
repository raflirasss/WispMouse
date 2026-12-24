// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/endgame-gear/ot.ts, src/drivers/endgame/egg-ot-hid.ts
//! Endgame Gear OT platform (VID 0x3367): XM1r (0x1903), OP1 (0x1906), OP1 RGB (0x1905), wired. Built from
//! OpenMouse's codec, which follows the vendor's own Electron tools (OP1 Config Software 1.6.400, XM1r 1.2.2);
//! OpenMouse calls it recognition grade and no mouse was tested here, so `verified: false`. Evidence and left-out
//! list: docs/endgame-protocol.md.
//!
//! - transport: 64-byte FEATURE report 0 on the 0xFFA1 / 0x00A5 collection only: `[0, comtype, packetId, payload]`.
//!   A query completes on the first non-empty, non-ACK (20) reply; a set completes on ACK or Response (21). The
//!   vendor's retry budget: 10 writes, 10 reads.
//! - session: kComSetPasswd (19) with the app's static password, then kComQueryFirmwareVersion (17).
//! - profile 0 as a 118-byte effect struct, read with kComQueryProfileData (51) per block (main, keyboard, name,
//!   cpiY, wireless, rgb) and written whole with kComSetProfileData (52), six packets, in the vendor's order.
//! - settings: four CPI stages (X @4, Y @103), active stage @16 (read only), poll-rate index @17 (0 = 1000 ...
//!   3 = 125 Hz), lift-off @23 (1 = 1 mm, 2 = 2 mm), profile flags @12 (bit 3 angle snap, 5 motion sync smooth,
//!   6 ripple, 14 motion sync responsive, 15 slam-click filter).
//!
//! Sent: the session pair, profile queries, profile writes that change only the fields above. Never: firmware
//! setup / data / reset (8, 9, 18), flash / clear / save / reset-mouse (22, 35, 36, 37), macros, buttons, LEDs,
//! profile switch.


use super::{check_settings, Caps, Connect, Ctx, Driver, DpiRange, Extra, Onboard, TOGGLE};
use crate::hid;
use crate::protocol::{Firmware, Settings, DEFAULT_SETTINGS};

pub const VID: u16 = 0x3367;
const PAGE: u16 = 0xFFA1;
const USAGE: u16 = 0x00A5;
const PACKET: usize = 64;
const C_QUERY_FW: u8 = 17;
const C_PASSWD: u8 = 19;
const C_ACK: u8 = 20;
const C_RESPONSE: u8 = 21;
const C_QUERY_PROFILE: u8 = 51;
const C_SET_PROFILE: u8 = 52;
const RETRIES: usize = 10;
pub const PASSWORD: &[u8; 32] = b"GEGJGYIKDCGBE9DWDKB27EAA7K9Z5J1P";

pub const EFFECT: usize = 118;
const FIRST: usize = EFFECT - 68;
const O_CPI: usize = 4;
const O_FLAGS: usize = 12;
const O_CPI_INDEX: usize = 16;
const O_POLL: usize = 17;
const O_LOD: usize = 23;
const O_CPI_Y: usize = 103;
const STAGES: usize = 4;
const KEEP: u8 = 0;

const F_SNAP: u32 = 1 << 3;
const F_SYNC_SMOOTH: u32 = 1 << 5;
const F_RIPPLE: u32 = 1 << 6;
const F_SYNC: u32 = 1 << 14;
const F_SLAM: u32 = 1 << 15;
const FLAGS_WRITABLE: u32 = F_SNAP | F_SYNC_SMOOTH | F_RIPPLE | F_SYNC | F_SLAM;

/// Profile blocks (id, effect offset, length) in the vendor's write order; the main block carries effect[0..FIRST].
pub const BLOCKS: [(u8, usize, usize); 6] =
    [(1, FIRST, 21), (2, FIRST + 21, 32), (3, FIRST + 53, 8), (4, FIRST + 61, 1), (6, FIRST + 62, 6), (0, 0, FIRST)];

const RATES: [u16; 4] = [125, 250, 500, 1000];
/// Poll-rate index per entry of `RATES` (`OT_POLL_RATE_HZ`: 0 = 1000, 1 = 500, 2 = 250, 3 = 125).
const POLL_INDEX: [u8; 4] = [3, 2, 1, 0];

const LOD: &[(u16, &str)] = &[(1, "1 mm"), (2, "2 mm")];
static EXTRAS: [Extra; 6] = [
    Extra { key: "lod", label: "Lift-off distance", options: LOD },
    Extra { key: "motion_sync", label: "Motion sync", options: TOGGLE },
    Extra { key: "motion_sync_smooth", label: "Motion sync halus", options: TOGGLE },
    Extra { key: "angle_snap", label: "Angle snapping", options: TOGGLE },
    Extra { key: "ripple", label: "Ripple control", options: TOGGLE },
    Extra { key: "slamclick", label: "Filter slam-click", options: TOGGLE },
];
const FLAG_EXTRAS: [(&str, u32); 5] =
    [("motion_sync", F_SYNC), ("motion_sync_smooth", F_SYNC_SMOOTH), ("angle_snap", F_SNAP), ("ripple", F_RIPPLE), ("slamclick", F_SLAM)];

/// `otCpiStep`: 50, or 100 above 10000.
static RANGES: [DpiRange; 2] = [DpiRange { min: 50, max: 10_000, step: 50 }, DpiRange { min: 10_100, max: 26_000, step: 100 }];

const USB_IDS: [(u16, u16); 3] = [(VID, 0x1903), (VID, 0x1906), (VID, 0x1905)];
const MODELS: [(u16, &str, u16); 3] =
    [(0x1903, "Endgame Gear XM1r", 19_000), (0x1906, "Endgame Gear OP1", 26_000), (0x1905, "Endgame Gear OP1 RGB", 26_000)];

pub static CAPS: Caps = Caps {
    id: "egg-ot",
    name: "Endgame Gear XM1r / OP1",
    models: &["Endgame Gear XM1r", "Endgame Gear OP1", "Endgame Gear OP1 RGB"],
    verified: false,
    settings: true,
    dpi_min: 50,
    dpi_max: 26_000,
    dpi_step: 50,
    rates_hz: &RATES,
    debounce_max: 0,
    debounce_opts: &[],
    dpi_ranges: &RANGES,
    max_stages: STAGES as u8,
    scroll_reverse: false,
    buttons: false,
    macros: false,
    onboard_autoclick: false,
    battery: false,
    extras: &EXTRAS,
    reset: false,
    onboard: Onboard { ..super::NO_ONBOARD },
    official_app: Some("Endgame Gear"),
    official_msg: "App resmi mouse sedang terbuka",
    official_exe: None,
    usb_ids: &USB_IDS,
};

fn u16le(b: &[u8], o: usize) -> u16 {
    b[o] as u16 | (b[o + 1] as u16) << 8
}

fn flags(e: &[u8]) -> u32 {
    u32::from_le_bytes([e[O_FLAGS], e[O_FLAGS + 1], e[O_FLAGS + 2], e[O_FLAGS + 3]])
}

fn dpi_ok(max: u16, v: u16) -> bool {
    (50..=max).contains(&v) && v % if v > 10_000 { 100 } else { 50 } == 0
}

/// A query packet for one block of profile 0 (`otEncodeQueryPacket`).
pub fn query(block: u8) -> [u8; PACKET] {
    let mut p = [0u8; PACKET];
    p[1] = C_QUERY_PROFILE;
    p[3] = block;
    p
}

pub fn passwd() -> [u8; PACKET] {
    let mut p = [0u8; PACKET];
    p[1] = C_PASSWD;
    p[3..35].copy_from_slice(PASSWORD);
    p
}

pub fn query_firmware() -> [u8; PACKET] {
    let mut p = [0u8; PACKET];
    p[1] = C_QUERY_FW;
    p
}

/// The six kComSetProfileData packets of an effect (`otEncodeProfilePackets`).
pub fn profile_packets(e: &[u8]) -> Vec<[u8; PACKET]> {
    BLOCKS
        .iter()
        .map(|&(block, off, len)| {
            let mut p = [0u8; PACKET];
            p[1] = C_SET_PROFILE;
            if block == 0 {
                p[3..3 + FIRST].copy_from_slice(&e[..FIRST]);
            } else {
                p[3..7].copy_from_slice(&e[..4]);
                p[7..7 + len].copy_from_slice(&e[off..off + len]);
            }
            p[3] = block;
            p
        })
        .collect()
}

/// `otReassembleEffect`: replies by block id (payloads from byte 3).
pub fn reassemble(replies: &[(u8, Vec<u8>)]) -> Option<Vec<u8>> {
    let mut e = vec![0u8; EFFECT];
    for &(block, off, len) in &BLOCKS {
        let r = &replies.iter().find(|(b, _)| *b == block)?.1;
        if block == 0 {
            e[..FIRST].copy_from_slice(r.get(..FIRST)?);
        } else {
            e[off..off + len].copy_from_slice(r.get(4..4 + len)?);
        }
    }
    Some(e)
}

/// Read-only and session packets, checked right before they go out. Profile writes are checked by `diff_ok`.
pub fn plain_ok(p: &[u8; PACKET]) -> bool {
    p[0] == 0
        && p[2] == 0
        && match p[1] {
            C_PASSWD => *p == passwd(),
            C_QUERY_FW => p[3..].iter().all(|&b| b == 0),
            C_QUERY_PROFILE => BLOCKS.iter().any(|b| b.0 == p[3]) && p[4..].iter().all(|&b| b == 0),
            _ => false,
        }
}

/// The whitelist for profile writes: `new` differs from the read effect only in proven fields, with offered values.
pub fn diff_ok(max_dpi: u16, base: &[u8], new: &[u8]) -> bool {
    if base.len() != EFFECT || new.len() != EFFECT {
        return false;
    }
    let field = |i: usize| (O_CPI..O_CPI + 8).contains(&i) || (O_FLAGS..O_FLAGS + 4).contains(&i) || (O_CPI_Y..O_CPI_Y + 8).contains(&i) || i == O_POLL || i == O_LOD;
    if (0..EFFECT).any(|i| base[i] != new[i] && !field(i)) {
        return false;
    }
    (flags(base) ^ flags(new)) & !FLAGS_WRITABLE == 0
        && (base[O_POLL] == new[O_POLL] || POLL_INDEX.contains(&new[O_POLL]))
        && (base[O_LOD] == new[O_LOD] || LOD.iter().any(|(v, _)| *v == new[O_LOD] as u16))
        && (0..STAGES).all(|s| {
            let (x, y) = (O_CPI + 2 * s, O_CPI_Y + 2 * s);
            (base[x..x + 2] == new[x..x + 2] && base[y..y + 2] == new[y..y + 2]) || (u16le(new, x) == u16le(new, y) && dpi_ok(max_dpi, u16le(new, x)))
        })
}

pub fn parse(e: &[u8]) -> Settings {
    let mut s = DEFAULT_SETTINGS;
    s.dpi_count = STAGES as u8;
    s.dpi = [0; crate::protocol::STAGES];
    for i in 0..STAGES {
        s.dpi[i] = u16le(e, O_CPI + 2 * i);
    }
    s.active_stage = if (e[O_CPI_INDEX] as usize) < STAGES { e[O_CPI_INDEX] + 1 } else { KEEP };
    s.rate_idx = POLL_INDEX.iter().position(|&p| p == e[O_POLL]).map_or(KEEP, |i| i as u8 + 1);
    s.debounce_ms = 0;
    s.scroll_reversed = false;
    s.extras.clear();
    if LOD.iter().any(|(v, _)| *v == e[O_LOD] as u16) {
        s.extras.insert("lod".into(), e[O_LOD] as u16);
    }
    let f = flags(e);
    for (k, bit) in FLAG_EXTRAS {
        s.extras.insert(k.into(), (f & bit != 0) as u16);
    }
    s
}

fn patch(e: &[u8], cur: &Settings, new: &Settings, max_dpi: u16) -> Result<Vec<u8>, String> {
    if new.active_stage != cur.active_stage && cur.active_stage != KEEP {
        return Err("stage aktif hanya bisa diganti dengan tombol DPI di mouse".into());
    }
    let mut out = e.to_vec();
    for i in 0..STAGES {
        if new.dpi[i] != cur.dpi[i] {
            let v = new.dpi[i];
            if !dpi_ok(max_dpi, v) {
                return Err(format!("DPI {v} tidak didukung mouse ini"));
            }
            out[O_CPI + 2 * i..O_CPI + 2 * i + 2].copy_from_slice(&v.to_le_bytes());
            out[O_CPI_Y + 2 * i..O_CPI_Y + 2 * i + 2].copy_from_slice(&v.to_le_bytes());
        }
    }
    if new.rate_idx != KEEP && new.rate_idx != cur.rate_idx {
        out[O_POLL] = POLL_INDEX[new.rate_idx as usize - 1];
    }
    let changed = |k: &str| new.extras.get(k).filter(|v| cur.extras.get(k) != Some(v)).copied();
    if let Some(v) = changed("lod") {
        out[O_LOD] = v as u8;
    }
    let mut f = flags(e);
    for (k, bit) in FLAG_EXTRAS {
        match changed(k) {
            Some(1) => f |= bit,
            Some(_) => f &= !bit,
            None => {}
        }
    }
    out[O_FLAGS..O_FLAGS + 4].copy_from_slice(&f.to_le_bytes());
    Ok(out)
}

// ---------- driver ----------

pub struct EggOt {
    dev: Option<hid::Device>,
    present: Vec<(u16, u16)>,
    max_dpi: u16,
    #[cfg(test)]
    sim: Option<tests::Sim>,
}

impl Default for EggOt {
    fn default() -> Self {
        EggOt {
            dev: None,
            present: Vec::new(),
            max_dpi: 26_000,
            #[cfg(test)]
            sim: None,
        }
    }
}

impl EggOt {
    fn scan(&self) -> Vec<(u16, u16)> {
        let ids = hid::present_ids();
        USB_IDS.iter().copied().filter(|id| ids.contains(id)).collect()
    }

    fn set(&mut self, p: &[u8; PACKET]) -> Result<(), String> {
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            sim.set(p);
            return Ok(());
        }
        self.dev.as_mut().ok_or("device belum dibuka")?.set_feature(0, &p[1..])
    }

    fn get(&mut self) -> Result<[u8; PACKET], String> {
        #[cfg(test)]
        if let Some(sim) = self.sim.as_mut() {
            return Ok(sim.get());
        }
        let r = self.dev.as_mut().ok_or("device belum dibuka")?.get_feature(0)?;
        let mut out = [0u8; PACKET];
        let n = r.len().min(PACKET);
        out[..n].copy_from_slice(&r[..n]);
        Ok(out)
    }

    /// `exchange`: one packet, then the reply the vendor waits for. `profile` = a profile write already checked by
    /// `diff_ok`; anything else must pass `plain_ok`.
    fn exchange(&mut self, p: &[u8; PACKET], expect: bool, profile: bool) -> Result<[u8; PACKET], String> {
        if !(plain_ok(p) || profile && p[1] == C_SET_PROFILE) {
            return Err(format!("paket {:02X} tidak ada di whitelist Endgame Gear OT", p[1]));
        }
        for _ in 0..RETRIES {
            self.set(p)?;
            for _ in 0..RETRIES {
                let r = self.get()?;
                if r[1] == 0 {
                    continue;
                }
                if expect {
                    if r[1] == C_ACK {
                        continue;
                    }
                    return Ok(r);
                } else if r[1] == C_ACK || r[1] == C_RESPONSE {
                    return Ok(r);
                }
            }
        }
        Err("mouse tidak menjawab".into())
    }

    fn session(&mut self) -> Option<String> {
        let _ = self.exchange(&passwd(), false, false);
        let r = self.exchange(&query_firmware(), true, false).ok()?;
        Some(r[3..9].iter().map(|b| format!("{b:02X}")).collect::<Vec<_>>().join(""))
    }

    fn load(&mut self) -> Result<Vec<u8>, String> {
        let mut replies = Vec::new();
        for block in [0u8, 1, 2, 3, 4, 6] {
            let r = self.exchange(&query(block), true, false)?;
            replies.push((block, r[3..].to_vec()));
        }
        let e = reassemble(&replies).ok_or("profil tidak lengkap")?;
        if !(0..STAGES).all(|i| (50..=26_000).contains(&u16le(&e, O_CPI + 2 * i))) || e[O_POLL] > 3 {
            return Err("profil di mouse tidak terbaca".into());
        }
        Ok(e)
    }

    fn write(&mut self, base: &[u8], new: &[u8], undo: bool) -> Result<(), String> {
        if !undo && !diff_ok(self.max_dpi, base, new) {
            return Err("perubahan profil tidak ada di whitelist Endgame Gear OT".into());
        }
        for p in profile_packets(new) {
            self.exchange(&p, false, true)?;
        }
        Ok(())
    }

    fn publish(&self, cx: &Ctx, s: Settings) {
        cx.update(|st| {
            st.settings = Some(s);
            st.responding = true;
            st.error = None;
        });
    }

    fn open(&mut self, pid: u16) -> Option<Result<(), String>> {
        let mut why = None;
        for (path, _) in hid::find_named(VID, pid, PAGE, Some(USAGE)) {
            match hid::Device::open_shared(&path) {
                Ok(d) => self.dev = Some(d),
                Err(e) => {
                    why = Some(Err(format!("gagal membuka device: {e}")));
                    continue;
                }
            }
            return Some(Ok(()));
        }
        why
    }
}

impl Driver for EggOt {
    fn caps(&self) -> &'static Caps {
        &CAPS
    }

    fn connect(&mut self, cx: &Ctx) -> Connect {
        let present = self.scan();
        let mut last = None;
        for &(_, pid) in &present {
            match self.open(pid) {
                Some(Ok(())) => {
                    let fw = self.session().unwrap_or_default();
                    if self.load().is_err() {
                        self.release();
                        continue;
                    }
                    let (_, name, max) = MODELS.iter().copied().find(|m| m.0 == pid).expect("listed");
                    self.max_dpi = max;
                    self.present = present.clone();
                    cx.update(|s| {
                        s.connected = true;
                        s.responding = false;
                        s.cable = true;
                        s.mode = Some("USB".into());
                        s.error = None;
                        s.battery_none = true;
                        s.firmware = Some(Firmware { name: name.into(), receiver: String::new(), mouse: fw, model: name.into(), max_dpi: max });
                    });
                    return Connect::Ok;
                }
                Some(Err(e)) => last = Some(e),
                None => {}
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
        match self.load() {
            Ok(e) => self.publish(cx, parse(&e)),
            Err(e) => cx.update(|st| {
                st.responding = false;
                st.error = Some(format!("baca setting gagal: {e}"));
            }),
        }
    }

    fn read_battery(&mut self, _cx: &Ctx) -> Option<crate::protocol::Battery> {
        None
    }

    fn fresh_settings(&mut self, cx: &Ctx) -> Result<Option<Settings>, String> {
        let s = parse(&self.load().map_err(|e| format!("baca setting gagal: {e}"))?);
        self.publish(cx, s.clone());
        Ok(Some(s))
    }

    fn pump(&mut self, _cx: &Ctx) {}

    fn apply_settings(&mut self, cx: &Ctx, new: Settings) -> Result<(), String> {
        let e = self.load().map_err(|e| format!("baca setting gagal: {e}"))?;
        let cur = parse(&e);
        let fix = |s: &Settings| {
            let mut c = s.clone();
            if c.rate_idx == KEEP {
                c.rate_idx = 1;
            }
            if c.active_stage == KEEP {
                c.active_stage = 1;
            }
            c
        };
        check_settings(&CAPS, self.max_dpi, &fix(&new), &fix(&cur))?;
        let want = patch(&e, &cur, &new, self.max_dpi)?;
        if want == e {
            return Ok(());
        }
        let sent = self.write(&e, &want, false);
        let back = self.load();
        let ok = sent.is_ok() && back.as_ref().is_ok_and(|b| b[1..] == want[1..]);
        if !ok {
            let _ = self.write(&want, &e, true);
        }
        if let Ok(now) = self.load() {
            self.publish(cx, parse(&now));
        }
        sent?;
        back.map_err(|e| format!("baca ulang setting gagal: {e}"))?;
        if !ok {
            return Err("mouse tidak menyimpan setting (dibaca ulang berbeda); dikembalikan".into());
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::device::State;
    use std::sync::{Arc, Mutex};

    /// An OT mouse: answers queries from its effect struct and takes profile writes (unless `keep`).
    pub struct Sim {
        pub effect: Vec<u8>,
        pub keep: bool,
        pub pending: Vec<[u8; PACKET]>,
        reply: [u8; PACKET],
        pub sent: Vec<u8>,
    }

    impl Sim {
        pub fn new() -> Self {
            let mut e = vec![0u8; EFFECT];
            for (i, d) in [400u16, 800, 1600, 3200].iter().enumerate() {
                e[O_CPI + 2 * i..O_CPI + 2 * i + 2].copy_from_slice(&d.to_le_bytes());
                e[O_CPI_Y + 2 * i..O_CPI_Y + 2 * i + 2].copy_from_slice(&d.to_le_bytes());
            }
            e[3] = 5;
            e[O_CPI_INDEX] = 1;
            e[O_POLL] = 0;
            e[O_LOD] = 1;
            e[O_FLAGS..O_FLAGS + 4].copy_from_slice(&(F_RIPPLE | (1 << 12)).to_le_bytes());
            e[60] = 0x42; // a key binding byte that must survive
            Sim { effect: e, keep: false, pending: Vec::new(), reply: [0; PACKET], sent: Vec::new() }
        }

        pub fn set(&mut self, p: &[u8; PACKET]) {
            self.sent.push(p[1]);
            self.reply = [0; PACKET];
            match p[1] {
                C_PASSWD => self.reply[1] = C_ACK,
                C_QUERY_FW => {
                    self.reply[1] = C_QUERY_FW;
                    self.reply[3] = 0x01;
                }
                C_QUERY_PROFILE => {
                    let block = p[3];
                    self.reply[1] = C_QUERY_PROFILE;
                    if block == 0 {
                        self.reply[3..3 + FIRST].copy_from_slice(&self.effect[..FIRST]);
                        self.reply[3] = 0;
                    } else {
                        let &(_, off, len) = BLOCKS.iter().find(|b| b.0 == block).unwrap();
                        self.reply[3] = block;
                        self.reply[4..7].copy_from_slice(&self.effect[1..4]);
                        self.reply[7..7 + len].copy_from_slice(&self.effect[off..off + len]);
                    }
                }
                C_SET_PROFILE => {
                    self.pending.push(*p);
                    self.reply[1] = C_ACK;
                    if self.pending.len() == 6 {
                        let replies: Vec<_> = self.pending.drain(..).map(|q| (q[3], q[3..].to_vec())).collect();
                        let mut e = reassemble(&replies).unwrap();
                        e[0] = self.effect[0]; // block id byte of the main packet
                        if !self.keep {
                            self.effect = e;
                        }
                    }
                }
                _ => panic!("unexpected packet {:02X}", p[1]),
            }
        }

        pub fn get(&mut self) -> [u8; PACKET] {
            self.reply
        }
    }

    fn ctx() -> (Ctx, Arc<Mutex<State>>) {
        let shared = Arc::new(Mutex::new(State::default()));
        (Ctx { shared: shared.clone(), on_event: Box::new(|_, _| {}) }, shared)
    }

    fn driver() -> EggOt {
        EggOt { sim: Some(Sim::new()), ..Default::default() }
    }

    /// Packets as OpenMouse's otEncodeSetPasswdPacket / otEncodeQueryPacket / otEncodeProfilePacket build them.
    #[test]
    fn packets_match_openmouse() {
        let p = passwd();
        assert_eq!(&p[..4], &[0, 19, 0, b'G']);
        assert_eq!(&p[3..35], PASSWORD);
        assert!(p[35..].iter().all(|&b| b == 0));
        assert_eq!(&query(3)[..5], &[0, 51, 0, 3, 0]);
        let e: Vec<u8> = (0..EFFECT as u8).collect();
        let packets = profile_packets(&e);
        assert_eq!(packets.iter().map(|p| p[3]).collect::<Vec<_>>(), vec![1, 2, 3, 4, 6, 0]);
        // keyboard block: block id, effect[1..4], then effect[50..71]
        assert_eq!(&packets[0][3..8], &[1, 1, 2, 3, 50]);
        assert_eq!(packets[0][7 + 20], 70);
        // main block: effect[0..50] with the block id over byte 0
        assert_eq!(&packets[5][3..6], &[0, 1, 2]);
        assert_eq!(packets[5][3 + 49], 49);
        assert!(packets.iter().all(|p| p[1] == 52 && p[0] == 0 && p[2] == 0));
        assert_eq!(FIRST, 50);
    }

    #[test]
    fn whitelist_refuses_firmware_and_flash() {
        assert!(plain_ok(&passwd()) && plain_ok(&query_firmware()) && plain_ok(&query(6)));
        assert!(!plain_ok(&query(5)));
        for c in [8u8, 9, 12, 18, 22, 35, 36, 37, 52] {
            let mut p = [0u8; PACKET];
            p[1] = c;
            assert!(!plain_ok(&p), "{c}");
        }
        let base = Sim::new().effect;
        let mut n = base.clone();
        n[O_LOD] = 2;
        assert!(diff_ok(19_000, &base, &n));
        n[39] = 9; // a button remap
        assert!(!diff_ok(19_000, &base, &n));
        let mut f = base.clone();
        f[O_FLAGS + 1] ^= 0x10; // bit 12, RGB
        assert!(!diff_ok(19_000, &base, &f));
        let mut d = base.clone();
        d[O_CPI..O_CPI + 2].copy_from_slice(&20_000u16.to_le_bytes());
        d[O_CPI_Y..O_CPI_Y + 2].copy_from_slice(&20_000u16.to_le_bytes());
        assert!(!diff_ok(19_000, &base, &d), "XM1r tops out at 19000");
        assert!(diff_ok(26_000, &base, &d));
        assert!(!dpi_ok(26_000, 10_050) && dpi_ok(26_000, 10_100));
    }

    #[test]
    fn read_apply_and_rollback() {
        let (cx, st) = ctx();
        let mut d = driver();
        assert!(d.session().is_some());
        d.read_all(&cx);
        let s = st.lock().unwrap().settings.clone().unwrap();
        assert_eq!((s.rate_idx, s.active_stage, s.dpi_count), (4, 2, 4));
        assert_eq!((s.extras["lod"], s.extras["ripple"], s.extras["motion_sync"]), (1, 1, 0));
        let mut new = s.clone();
        new.rate_idx = 1;
        new.dpi[3] = 12_000;
        new.extras.insert("motion_sync".into(), 1);
        new.extras.insert("ripple".into(), 0);
        new.extras.insert("lod".into(), 2);
        d.apply_settings(&cx, new).unwrap();
        let e = &d.sim.as_ref().unwrap().effect;
        assert_eq!((e[O_POLL], e[O_LOD], u16le(e, O_CPI + 6), u16le(e, O_CPI_Y + 6)), (3, 2, 12_000, 12_000));
        assert_eq!(flags(e), F_SYNC | (1 << 12), "RGB bit kept, ripple off, motion sync on");
        assert_eq!(e[60], 0x42);
        d.sim.as_mut().unwrap().keep = true;
        let mut again = st.lock().unwrap().settings.clone().unwrap();
        again.dpi[0] = 500;
        assert!(d.apply_settings(&cx, again).is_err());
        let mut stage = st.lock().unwrap().settings.clone().unwrap();
        stage.active_stage = 1;
        assert!(d.apply_settings(&cx, stage).unwrap_err().contains("stage aktif"));
        assert!(CAPS.rates_hz.iter().all(|&r| r < 8000));
    }

    /// Behind the code that talks to Windows, which leaves the zero in front of these reports out of its count.
    #[test]
    fn answers_through_windows() {
        for (_, pid) in USB_IDS {
            let mut s = Sim::new();
            let _m = crate::replay::feature_mouse(VID, pid, "", &[crate::replay::col(PAGE, USAGE, 0, 0, PACKET as u16)], move |f| match f {
                Some(f) => {
                    s.set(&[&[0], f].concat().try_into().unwrap());
                    vec![]
                }
                None => s.get()[1..].to_vec(),
            });
            let (was, now) = crate::replay::whole_app(|s| s.dpi[1] = 900);
            assert_eq!(was.settings.unwrap().dpi[1], 800, "{pid:04X}");
            assert_eq!(now.settings.unwrap().dpi[1], 900, "{pid:04X}");
        }
    }
}
