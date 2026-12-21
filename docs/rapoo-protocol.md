# Rapoo VT2 (driver/rapoo.rs)

VID 0x24AE; PID 0x4622 (wired), 0x1422 (2.4 GHz receiver). Port of OpenMouse, whose docs report a physical VT2 tested over cable
and receiver (all writes read back and restored). Not tested here: `verified: false`.

## Sources
OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: `src/rapoo/index.ts`, `src/rapoo/vt2.ts`, `src/drivers/rapoo/vt2-hid.ts`;
`docs/rapoo-vt2.md`. The Rust tests reproduce the frame layout and register values of that doc.

## Protocol
- Collection: page 0xFF00 usage 2. Request = output report 0x06 (`link, A4 read | A5 write, len, addr u32 LE, data`; link 0xFF wired,
  0xA5 receiver). Answer = feature report 0x08 (`status 1 ok / 2 busy`, data at offset 4), polled up to 5 times.
- Identify (read-only): profile register 0x010C (< 8) and a DPI table that decodes (7 stages, 50..26000, active inside the count).
- Registers (base = 0x400 x profile): 0x880 polling code, 0x885 Motion Sync, 0x888/0x8C8 seven X/Y DPI words (+14 highest stage,
  +16 active), 0x8C0 press debounce, 0x8C3 flags (bit0 angle snap OFF, bit1 ripple OFF), 0x8C4 signed angle. Each write is read back and
  rolled back; the mouse stores settings itself (no store command).

## Never sent
Profile register, stage count byte, sleep timeout, release debounce, buttons, macros, firmware, 8000 Hz (a mouse already at 8000 Hz
shows "keep" and the code is never written).

## Caps
DPI 50..26000 step 50 (X = Y written together), 7 stages, rates 125..4000, debounce 0..32 (vendor table), extras motion_sync,
angle_snap, ripple, angle_tune. Basic variant: DPI/polling/debounce only. `family` = `[(0x24AE, 0xFF00)]`.

## Left out
**VT9 Pro (0x1205 / 0x4405)**: its answers come through `GET_REPORT(Input)` (`HidD_GetInputReport`), which `hid.rs` does not have; it needs
`Device::get_input(id)` first. Also its lift-off scale is not established in OpenMouse. VT2 MAX / V2 ids are not documented there.
Battery is taken from the mouse's own input report 0x07 (byte 7 of data) only.
