# HUAWEI Wireless Mouse GT (driver/huawei.rs)

VID 0x12D1; PID 0x10A8 (cable), 0x10B0 (cable, type 1), 0x10B1 (Bluetooth). Port of OpenMouse, not tested on a real mouse: `verified: false`.

## Sources
OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: `src/huawei/*.ts`, `src/drivers/huawei/*.ts` (the files named in the header of `huawei.rs`).

## Protocol
Frame `[id][0xC0 read | 0x40 write][cmd][len lo][len hi][payload]`, ack `EC AC` at bytes 5..6. Cable: report id 0, page 0xFF00.
Bluetooth: report id 4, page 0xFF05, 20-byte reports. Identify (read-only): info read; the pid in the reply must equal the device's pid.

## Sent / never sent
Sent: info read, battery read (0x0A), polling write (0x04, cable only), DPI table write / stage select (0x06), settings store (0x60, only from
`save_to_mouse`). Never: factory reset, part reset, pairing, lighting, buttons, macros.

## Caps
Five stages x100 (100..16000, stage values not editable), active stage selectable, rates 125/250/500/1000 on the cable (wire map 1000,500,250,125);
over Bluetooth the polling list is empty and writes are refused. Battery. `settings_volatile` + `save_permanent`. `family` =
`[(0x12D1,0xFF00),(0x12D1,0xFF05)]`.

## Left out
Lighting, buttons, macros, reset, pairing, any firmware path.
