// Ported from OpenMouse (AGPL-3.0) @7f0c253: src/8bitdo/index.ts, src/drivers/8bitdo/hid.ts
//! 8BitDo Retro R8 Mouse through its 2.4 GHz receiver (2DC8:5206), vendor collection 0xFF00 / usage 1,
//! 64-byte unnumbered reports. Mouse settings are read with `01 06 <cmd> 01` and written with `01 06 <cmd> 04`;
//! the receiver first acknowledges with `21 ...` and the mouse's own reply follows. See docs/8bitdo-protocol.md.
//!
//! Wispmouse sends only the vendor tool's lift-off, active-stage, DPI-table and polling frames (and the read-only
//! queries). The receiver's `06 04 ..` / `06 07 ..` frames (flash erase / reset) and the mouse commands 0x1E, 0x20
//! (the R8 drops off the receiver) and 0x33 (profile wipe) are never sent.

use std::collections::BTreeMap;

use super::budget::{self, wait_for, Engine, Ident, Link, Proto, Spec, Xfer, KEEP, MODE_DONGLE};
use super::{Caps, Extra, Onboard};
use crate::protocol::{Battery, Firmware, Settings, STAGES};

pub const VID: u16 = 0x2DC8;
const PID_R8: u16 = 0x5206;
const IDS: &[(u16, u16)] = &[(VID, PID_R8)];

const CMD_POLLING: u8 = 0x0D;
const CMD_ACTIVE: u8 = 0x12;
const CMD_LIFT: u8 = 0x26;
const CMD_TABLE: u8 = 0x28;
/// Settings OpenMouse reads (the write set plus wheel direction/speed, edition, handedness; the last four unused here).
const READABLE: [u8; 8] = [0x0D, 0x12, 0x23, 0x24, 0x25, 0x26, 0x27, 0x28];
const OP_READ: u8 = 0x01;
const OP_WRITE: u8 = 0x04;
const LEN: usize = 64;

const DPI_MIN: u16 = 50;
const DPI_MAX: u16 = 26000;
const DPI_STEP: u16 = 50;
/// Every rate the R8 stores is offered except 8000 Hz (never written).
const RATES: [u16; 6] = [125, 250, 500, 1000, 2000, 4000];
const LIFT: &[(u16, &str)] = &[(1, "Lebih rendah"), (2, "Lebih tinggi")];
static EXTRAS: [Extra; 1] = [Extra { key: "lod", label: "Jarak angkat (LOD)", options: LIFT }];

fn valid_dpi(d: u16) -> bool {
    (DPI_MIN..=DPI_MAX).contains(&d) && d % DPI_STEP == 0
}

fn frame(cmd: u8, op: u8, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![0u8; LEN];
    f[..4].copy_from_slice(&[0x01, 0x06, cmd, op]);
    f[4..4 + payload.len()].copy_from_slice(payload);
    f
}

fn read_frame(cmd: u8, args: &[u8]) -> Vec<u8> {
    frame(cmd, OP_READ, args)
}

fn receiver_frame(class: u8, id: u8) -> Vec<u8> {
    let mut f = vec![0u8; LEN];
    f[..4].copy_from_slice(&[0x06, class, id, OP_READ]);
    f
}

fn version_frame() -> Vec<u8> {
    let mut f = vec![0u8; LEN];
    f[..4].copy_from_slice(&[0x01, 0x04, 0x04, OP_READ]);
    f
}

fn le(v: u16) -> [u8; 2] {
    v.to_le_bytes()
}
fn u16at(p: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([p.get(o).copied().unwrap_or(0), p.get(o + 1).copied().unwrap_or(0)])
}

/// Mouse frames that may be sent. Anything else (receiver flash / reset classes, 0x1E, 0x20, 0x33) is refused.
fn allowed(x: &Xfer) -> bool {
    let Xfer::Output(0, d) = x else { return false };
    if d.len() != LEN {
        return false;
    }
    let zero = |from: usize| d[from..].iter().all(|&b| b == 0);
    match (d[0], d[1]) {
        // receiver: link and version reads only
        (0x06, class) => d[3] == OP_READ && matches!((class, d[2]), (0x03, 0x0A) | (0x02, 0x03)) && zero(4),
        // mouse version read
        (0x01, 0x04) => d[2] == 0x04 && d[3] == OP_READ && zero(4),
        (0x01, 0x06) => {
            let cmd = d[2];
            if d[3] == OP_READ {
                return READABLE.contains(&cmd) && if cmd == CMD_TABLE { d[4] <= 1 && zero(5) } else { zero(4) };
            }
            if d[3] != OP_WRITE {
                return false;
            }
            match cmd {
                CMD_LIFT => (1..=2).contains(&d[4]) && zero(5),
                CMD_ACTIVE => d[4] == 6 && d[5] < 6 && valid_dpi(u16at(d, 6)) && zero(8),
                CMD_TABLE => {
                    d[4] <= 1
                        && d[5] & 0xC0 == 0
                        && (0..6).all(|i| {
                            let v = u16at(d, 6 + 2 * i);
                            valid_dpi(v) || (v == 0 && d[5] & (1 << i) == 0)
                        })
                        && zero(18)
                }
                CMD_POLLING => {
                    let (count, idx) = (d[4] as usize, d[5] as usize);
                    (1..=6).contains(&count)
                        && idx < count
                        && d[6..10] == [0, 0, 0, 0]
                        && (0..6).all(|i| {
                            let v = u16at(d, 10 + 2 * i);
                            v == 0 || RATES.contains(&v)
                        })
                        && zero(22)
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// Payload of the reply to `req`, or None: another command's answer, the receiver's forwarding acknowledgement,
/// or a reply that does not carry the request's op bit.
fn decode_reply(reply: &[u8], req: &[u8]) -> Option<Vec<u8>> {
    // Windows hands an unnumbered report over with a leading 0
    let r = if reply.len() > LEN && reply[0] == 0 { &reply[1..] } else { reply };
    if r.len() < 4 || r[0] == 0x21 {
        return None;
    }
    let want = if req[0] == 0x06 { 0x26 } else { req[0] };
    if r[0] != want || r[1] != req[1] || r[2] != req[2] || r[3] & req[3] == 0 {
        return None;
    }
    Some(r[4..].to_vec())
}

fn txn(l: &mut dyn Link, req: Vec<u8>) -> Result<Vec<u8>, String> {
    l.drain()?;
    l.send(&Xfer::Output(0, req.clone()))?;
    let r = wait_for(l, 700, |r| decode_reply(r, &req).is_some())
        .map_err(|_| "mouse tidak menjawab (tidur atau belum terhubung ke receiver)".to_string())?;
    Ok(decode_reply(&r, &req).unwrap())
}

struct Polling {
    count: u8,
    slots: [u16; 6],
    active: usize,
}

struct Table {
    mask: u8,
    stages: [u16; 6],
}

fn parse_table(p: &[u8], axis: u8) -> Option<Table> {
    if p.len() < 14 || p[0] != axis {
        return None;
    }
    let mut stages = [0u16; 6];
    for (i, s) in stages.iter_mut().enumerate() {
        *s = u16at(p, 2 + 2 * i);
    }
    Some(Table { mask: p[1] & 0x3F, stages })
}

fn read_table(l: &mut dyn Link, axis: u8) -> Result<Table, String> {
    parse_table(&txn(l, read_frame(CMD_TABLE, &[axis]))?, axis).ok_or_else(|| "tabel DPI tidak dikenal".to_string())
}

fn read_polling(l: &mut dyn Link) -> Result<Polling, String> {
    parse_polling(&txn(l, read_frame(CMD_POLLING, &[]))?)
}

fn parse_polling(p: &[u8]) -> Result<Polling, String> {
    if p.len() < 16 {
        return Err("polling tidak dikenal".into());
    }
    let mut slots = [0u16; 6];
    for (i, s) in slots.iter_mut().enumerate() {
        *s = u16at(p, 4 + 2 * i);
    }
    let (count, active) = (p[0], p[1] as usize);
    if !(1..=6).contains(&count) || active >= count as usize || slots[active] == 0 {
        return Err("polling tidak dikenal".into());
    }
    Ok(Polling { count, slots, active })
}

/// (active slot, stage count) of the active-DPI answer.
fn read_active(l: &mut dyn Link) -> Result<(usize, u16), String> {
    let p = txn(l, read_frame(CMD_ACTIVE, &[]))?;
    if p.len() < 4 || p[0] == 0 || p[1] >= p[0] || u16at(&p, 2) == 0 {
        return Err("stage aktif tidak dikenal".into());
    }
    Ok((p[1] as usize, u16at(&p, 2)))
}

/// Slots of the enabled stages, in order.
fn enabled(t: &Table) -> Vec<usize> {
    (0..6).filter(|&i| t.stages[i] > 0 && t.mask & (1 << i) != 0).collect()
}

const fn caps() -> Caps {
    Caps {
        id: "8bitdo",
        name: "8BitDo Retro R8",
        models: &["8BitDo Retro R8 Mouse"],
        verified: false,
        settings: true,
        dpi_min: DPI_MIN,
        dpi_max: DPI_MAX,
        dpi_step: DPI_STEP,
        rates_hz: &RATES,
        debounce_max: 0,
        debounce_opts: &[],
        dpi_ranges: &[],
        max_stages: 6,
        scroll_reverse: false,
        buttons: false,
        macros: false,
        onboard_autoclick: false,
        battery: false,
        extras: &EXTRAS,
        reset: false,
        onboard: Onboard { ..super::NO_ONBOARD },
        official_app: Some("8BitDo Ultimate Software"),
        official_msg: "App resmi mouse sedang terbuka",
        official_exe: None,
        usb_ids: IDS,
    }
}

pub static CAPS: Caps = caps();

pub static SPEC: Spec = Spec {
    brand: "8BitDo",
    pages: &[(VID, 0xFF00, Some(1))],
    caps: &CAPS,
    basic: None,
    family: &[],
    allowed,
    shared: false,
    reply: None,
    rx_feature: &[],
    path_ok: budget::any_path,
};

#[derive(Default)]
pub struct EightBitDo;

impl Proto for EightBitDo {
    fn spec(&self) -> &'static Spec {
        &SPEC
    }

    fn identify(&mut self, l: &mut dyn Link, _vid: u16, pid: u16, _name: &str, listed: bool) -> Option<Ident> {
        if !listed || pid != PID_R8 {
            return None;
        }
        // receiver link query: the receiver answers `26 03 0a 11 <linked>` whether or not the mouse is on
        let p = txn(l, receiver_frame(0x03, 0x0A)).ok()?;
        let _ = p;
        Some(Ident { model: "8BitDo Retro R8".into(), caps: &CAPS, known: true, mode: MODE_DONGLE, cable: false })
    }

    fn read(&mut self, l: &mut dyn Link) -> Result<Settings, String> {
        let link = txn(l, receiver_frame(0x03, 0x0A))?;
        if link.first() != Some(&1) {
            return Err("mouse tidak terhubung ke receiver".into());
        }
        let (slot, _) = read_active(l)?;
        let t = read_table(l, 0)?;
        let on = enabled(&t);
        let active = on.iter().position(|&s| s == slot).ok_or("stage aktif tidak aktif di tabel")?;
        let mut dpi = [0u16; STAGES];
        for (n, &s) in on.iter().enumerate().take(STAGES) {
            dpi[n] = t.stages[s];
        }
        let pol = read_polling(l)?;
        let hz = pol.slots[pol.active];
        let rate_idx = RATES.iter().position(|&r| r == hz).map_or(KEEP, |i| i as u8 + 1);
        let mut extras = BTreeMap::new();
        let lift = txn(l, read_frame(CMD_LIFT, &[]))?;
        if matches!(lift.first(), Some(1 | 2)) {
            extras.insert("lod".to_string(), lift[0] as u16);
        }
        Ok(Settings { rate_idx, dpi_count: on.len() as u8, active_stage: active as u8 + 1, dpi, scroll_reversed: false, debounce_ms: 0, extras })
    }

    fn write(&mut self, l: &mut dyn Link, cur: &Settings, new: &Settings) -> Result<(), String> {
        let ack = |l: &mut dyn Link, f: Vec<u8>| txn(l, f).map(|_| ()).map_err(|e| format!("tulis gagal: {e}"));
        let mut tx = read_table(l, 0)?;
        let mut ty = read_table(l, 1)?;
        let on = enabled(&tx);
        if on.len() != cur.dpi_count as usize {
            return Err("tabel DPI berubah di mouse; cek lagi lalu terapkan".into());
        }
        let mut table_changed = false;
        for (n, &slot) in on.iter().enumerate() {
            if new.dpi[n] != cur.dpi[n] {
                tx.stages[slot] = new.dpi[n];
                ty.stages[slot] = new.dpi[n];
                table_changed = true;
            }
        }
        let table_frame = |axis: u8, t: &Table| {
            let mut p = vec![axis, t.mask];
            p.extend(t.stages.iter().flat_map(|&v| le(v)));
            frame(CMD_TABLE, OP_WRITE, &p)
        };
        if table_changed {
            ack(l, table_frame(0, &tx))?;
            ack(l, table_frame(1, &ty))?;
        }
        let a_new = new.active_stage as usize - 1;
        let active_dpi_changed = table_changed && new.dpi[a_new] != cur.dpi[a_new];
        if new.active_stage != cur.active_stage || active_dpi_changed {
            let slot = *on.get(a_new).ok_or("stage di luar batas")?;
            let mut p = vec![6u8, slot as u8];
            p.extend(le(tx.stages[slot]));
            ack(l, frame(CMD_ACTIVE, OP_WRITE, &p))?;
        }
        if new.rate_idx != cur.rate_idx && new.rate_idx != KEEP {
            let hz = *RATES.get(new.rate_idx as usize - 1).ok_or("polling di luar batas")?;
            let pol = read_polling(l)?;
            let idx = pol.slots[..pol.count as usize].iter().position(|&s| s == hz).ok_or_else(|| format!("mouse tidak punya polling {hz} Hz"))?;
            let mut p = vec![pol.count, idx as u8, 0, 0, 0, 0];
            p.extend(pol.slots.iter().flat_map(|&v| le(v)));
            ack(l, frame(CMD_POLLING, OP_WRITE, &p))?;
        }
        if let Some(&v) = new.extras.get("lod") {
            if cur.extras.get("lod") != Some(&v) {
                ack(l, frame(CMD_LIFT, OP_WRITE, &[v as u8]))?;
            }
        }
        Ok(())
    }

    fn battery(&mut self, _l: &mut dyn Link) -> Option<Battery> {
        None
    }

    fn firmware(&mut self, l: &mut dyn Link) -> Option<Firmware> {
        let ver = |p: &[u8]| {
            (p.len() >= 15 && (p[8] != 0 || p[14] != 0)).then(|| format!("{}.{:02}", p[8], p[14]))
        };
        let mouse = txn(l, version_frame()).ok().and_then(|p| ver(&p)).unwrap_or_default();
        let receiver = txn(l, receiver_frame(0x02, 0x03)).ok().and_then(|p| ver(&p)).unwrap_or_default();
        Some(Firmware { name: "8BitDo Retro R8".into(), receiver, mouse, model: "8BitDo Retro R8".into(), max_dpi: DPI_MAX })
    }
}

pub fn eightbitdo() -> Engine<EightBitDo> {
    Engine::new(EightBitDo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::budget::testkit;
    use crate::driver::Driver;
    use std::sync::{Arc, Mutex};

    fn bytes(s: &str) -> Vec<u8> {
        let mut v: Vec<u8> = s.split_whitespace().map(|b| u8::from_str_radix(b, 16).unwrap()).collect();
        v.resize(LEN, 0);
        v
    }
    fn hex(d: &[u8], n: usize) -> String {
        d[..n].iter().map(|b| format!("{b:02x}")).collect::<Vec<_>>().join(" ")
    }

    // Replies captured from a Retro R8 N Edition (OpenMouse index.test.ts)
    const ACTIVE: &str = "01 06 12 11 06 01 b0 04 20 03 b0 04 40 06 60 09 80 0c 00 19";
    const TABLE_X: &str = "01 06 28 11 00 3f 20 03 b0 04 40 06 60 09 80 0c 00 19";
    const POLLING: &str = "01 06 0d 11 05 01 00 00 fa 00 f4 01 e8 03 d0 07 a0 0f";

    #[test]
    fn frames_match_openmouse() {
        assert_eq!(hex(&read_frame(CMD_ACTIVE, &[]), 5), "01 06 12 01 00");
        assert_eq!(hex(&read_frame(CMD_TABLE, &[1]), 5), "01 06 28 01 01");
        assert_eq!(hex(&receiver_frame(3, 0x0A), 4), "06 03 0a 01");
        assert_eq!(hex(&receiver_frame(2, 3), 4), "06 02 03 01");
        assert_eq!(hex(&version_frame(), 4), "01 04 04 01");
        assert_eq!(hex(&frame(CMD_LIFT, OP_WRITE, &[2]), 5), "01 06 26 04 02");
        let mut p = vec![6u8, 1];
        p.extend(le(1200));
        assert_eq!(hex(&frame(CMD_ACTIVE, OP_WRITE, &p), 8), "01 06 12 04 06 01 b0 04");
        let t = Table { mask: 0x3f, stages: [800, 1200, 1600, 2400, 3200, 6400] };
        let mut p = vec![1u8, t.mask];
        p.extend(t.stages.iter().flat_map(|&v| le(v)));
        assert_eq!(hex(&frame(CMD_TABLE, OP_WRITE, &p), 18), "01 06 28 04 01 3f 20 03 b0 04 40 06 60 09 80 0c 00 19");
        // polling is written two bytes later than it is read
        let mut p = vec![5u8, 2, 0, 0, 0, 0];
        p.extend([250u16, 500, 1000, 2000, 4000, 0].iter().flat_map(|&v| le(v)));
        assert_eq!(hex(&frame(CMD_POLLING, OP_WRITE, &p), 22), "01 06 0d 04 05 02 00 00 00 00 fa 00 f4 01 e8 03 d0 07 a0 0f 00 00");
    }

    #[test]
    fn replies_decode_only_for_their_request() {
        let active = read_frame(CMD_ACTIVE, &[]);
        let p = decode_reply(&bytes(ACTIVE), &active).unwrap();
        assert_eq!((p[0], p[1], u16at(&p, 2)), (6, 1, 1200));
        assert!(decode_reply(&bytes("26 03 0a 11 01"), &active).is_none());
        assert!(decode_reply(&bytes("21 06 12 01 00 14"), &active).is_none(), "forwarding ack");
        let link = receiver_frame(3, 0x0A);
        assert_eq!(decode_reply(&bytes("26 03 0a 11 01"), &link).unwrap()[0], 1);
        // a write is confirmed only with the write bit
        let w = frame(CMD_LIFT, OP_WRITE, &[1]);
        assert!(decode_reply(&bytes("01 06 26 14"), &w).is_some());
        assert!(decode_reply(&bytes("01 06 26 11 01"), &w).is_none());
        // Windows prefixes an unnumbered report with 0
        let mut pre = vec![0u8];
        pre.extend(bytes(ACTIVE));
        assert!(decode_reply(&pre, &active).is_some());
        let t = parse_table(&decode_reply(&bytes(TABLE_X), &read_frame(CMD_TABLE, &[0])).unwrap(), 0).unwrap();
        assert_eq!((t.mask, t.stages), (0x3f, [800, 1200, 1600, 2400, 3200, 6400]));
        let pol = parse_polling(&decode_reply(&bytes(POLLING), &read_frame(CMD_POLLING, &[])).unwrap()).unwrap();
        assert_eq!((pol.count, pol.active, pol.slots), (5, 1, [250, 500, 1000, 2000, 4000, 0]));
        assert!(parse_polling(&[5, 7, 0, 0, 0xfa, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]).is_err());
        assert_eq!(enabled(&Table { mask: 0b000101, stages: t.stages }), vec![0, 2]);
    }

    #[test]
    fn whitelist_refuses_everything_else() {
        let o = |d: Vec<u8>| Xfer::Output(0, d);
        assert!(allowed(&o(read_frame(CMD_ACTIVE, &[]))));
        assert!(allowed(&o(receiver_frame(2, 3))));
        assert!(allowed(&o(version_frame())));
        assert!(allowed(&o(frame(CMD_LIFT, OP_WRITE, &[1]))));
        for cmd in [0x1E, 0x20, 0x33] {
            assert!(!allowed(&o(read_frame(cmd, &[]))), "{cmd:#x}");
            assert!(!allowed(&o(frame(cmd, OP_WRITE, &[1]))), "{cmd:#x}");
        }
        // receiver flash erase / reset classes
        assert!(!allowed(&o(receiver_frame(4, 0))));
        assert!(!allowed(&o(receiver_frame(7, 0))));
        assert!(!allowed(&o(frame(CMD_LIFT, OP_WRITE, &[3]))));
        assert!(!allowed(&o(frame(0x23, OP_WRITE, &[1]))), "wheel direction is read-only here");
        let mut p = vec![6u8, 1];
        p.extend(le(1225));
        assert!(!allowed(&o(frame(CMD_ACTIVE, OP_WRITE, &p))));
        let mut p = vec![5u8, 0, 0, 0, 0, 0];
        p.extend([250u16, 500, 1000, 2000, 8000, 0].iter().flat_map(|&v| le(v)));
        assert!(!allowed(&o(frame(CMD_POLLING, OP_WRITE, &p))), "8000 Hz");
        assert!(!allowed(&Xfer::Feature(0, read_frame(CMD_ACTIVE, &[]))));
    }

    struct M {
        link: u8,
        slot: u8,
        mask: u8,
        x: [u16; 6],
        y: [u16; 6],
        rates: [u16; 6],
        rcount: u8,
        ridx: u8,
        lift: u8,
        writes: Vec<String>,
    }

    fn sim(m: &Arc<Mutex<M>>) -> budget::Sim {
        let mut s = budget::Sim::new(allowed);
        let a = m.clone();
        s.on_send = Box::new(move |x, q| {
            let mut m = a.lock().unwrap();
            let d = x.data().to_vec();
            let mut r = d.clone();
            r.iter_mut().skip(4).for_each(|b| *b = 0);
            if d[0] == 6 {
                r[0] = 0x26;
                r[3] = 0x11;
                r[4] = m.link;
            } else if d[1] == 4 {
                r[3] = 0x11;
            } else if d[3] == OP_READ {
                r[3] = 0x11;
                match d[2] {
                    CMD_ACTIVE => {
                        r[4] = 6;
                        r[5] = m.slot;
                        r[6..8].copy_from_slice(&le(m.x[m.slot as usize]));
                    }
                    CMD_TABLE => {
                        let t = if d[4] == 0 { m.x } else { m.y };
                        r[4] = d[4];
                        r[5] = m.mask;
                        for i in 0..6 {
                            r[6 + 2 * i..8 + 2 * i].copy_from_slice(&le(t[i]));
                        }
                    }
                    CMD_POLLING => {
                        r[4] = m.rcount;
                        r[5] = m.ridx;
                        for i in 0..6 {
                            r[8 + 2 * i..10 + 2 * i].copy_from_slice(&le(m.rates[i]));
                        }
                    }
                    CMD_LIFT => r[4] = m.lift,
                    _ => {}
                }
            } else {
                // write: apply, answer with the write bit
                r[3] = 0x14;
                m.writes.push(hex(&d, 6));
                match d[2] {
                    CMD_ACTIVE => m.slot = d[5],
                    CMD_TABLE => {
                        let mut t = [0u16; 6];
                        for i in 0..6 {
                            t[i] = u16at(&d, 6 + 2 * i);
                        }
                        if d[4] == 0 {
                            m.x = t
                        } else {
                            m.y = t
                        }
                    }
                    CMD_POLLING => {
                        m.ridx = d[5];
                    }
                    CMD_LIFT => m.lift = d[4],
                    _ => {}
                }
            }
            // the receiver acknowledges first, then the mouse answers
            let mut ack = vec![0x21u8, d[1], d[2], 0x01];
            ack.resize(LEN, 0);
            q.push_back(ack);
            q.push_back(r);
        });
        s
    }

    fn mouse() -> Arc<Mutex<M>> {
        Arc::new(Mutex::new(M {
            link: 1,
            slot: 1,
            mask: 0x3f,
            x: [800, 1200, 1600, 2400, 3200, 6400],
            y: [800, 1200, 1600, 2400, 3200, 6400],
            rates: [250, 500, 1000, 2000, 4000, 0],
            rcount: 5,
            ridx: 1,
            lift: 1,
            writes: vec![],
        }))
    }

    #[test]
    fn reads_the_captured_mouse() {
        let m = mouse();
        let mut e = eightbitdo();
        e.sim = Some(sim(&m));
        e.set_ident(testkit::ident("r8", &CAPS, true));
        let (cx, _) = testkit::ctx();
        let s = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((s.dpi_count, s.active_stage, s.rate_idx), (6, 2, 3));
        assert_eq!(&s.dpi[..6], &[800, 1200, 1600, 2400, 3200, 6400]);
        assert_eq!(s.extras["lod"], 1);
        // mouse off: only the acknowledgement would come
        m.lock().unwrap().link = 0;
        assert!(e.fresh_settings(&cx).is_err());
    }

    #[test]
    fn writes_table_active_polling_and_lift() {
        let m = mouse();
        let mut e = eightbitdo();
        e.sim = Some(sim(&m));
        e.set_ident(testkit::ident("r8", &CAPS, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        let mut new = cur.clone();
        new.dpi[1] = 1400; // the active stage
        new.rate_idx = 4; // 1000 Hz
        new.extras.insert("lod".into(), 2);
        e.apply_settings(&cx, new).unwrap();
        let m = m.lock().unwrap();
        assert_eq!((m.x[1], m.y[1], m.slot, m.ridx, m.lift), (1400, 1400, 1, 2, 2));
        assert_eq!(m.writes.len(), 5, "{:?}", m.writes);
        assert!(m.writes.iter().all(|w| !w.starts_with("06")));
    }

    #[test]
    fn a_rate_the_mouse_lacks_is_refused_and_disabled_stages_are_skipped() {
        let m = mouse();
        m.lock().unwrap().mask = 0b000101;
        m.lock().unwrap().slot = 2;
        let mut e = eightbitdo();
        e.sim = Some(sim(&m));
        e.set_ident(testkit::ident("r8", &CAPS, true));
        let (cx, _) = testkit::ctx();
        let cur = e.fresh_settings(&cx).unwrap().unwrap();
        assert_eq!((cur.dpi_count, cur.active_stage, cur.dpi[1]), (2, 2, 1600));
        let mut new = cur.clone();
        new.rate_idx = 1; // 125 Hz is not in this mouse's list
        assert!(e.apply_settings(&cx, new).is_err());
        let mut new = cur.clone();
        new.dpi[0] = 1000;
        e.apply_settings(&cx, new).unwrap();
        assert_eq!(m.lock().unwrap().x[0], 1000);
        assert_eq!(m.lock().unwrap().x[1], 1200, "disabled slot untouched");
        assert!(CAPS.rates_hz.iter().all(|&r| r < 8000));
    }

    #[test]
    fn identify_needs_the_receiver_to_answer() {
        let m = mouse();
        let mut s = sim(&m);
        let id = EightBitDo.identify(&mut s, VID, PID_R8, "", true).unwrap();
        assert!(!id.cable && id.known);
        assert!(EightBitDo.identify(&mut s, VID, 0x5205, "", false).is_none());
        let f = EightBitDo.firmware(&mut s).unwrap();
        assert_eq!(f.mouse, "");
    }
}
