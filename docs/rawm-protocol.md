# RAWM (driver/rawm.rs)

VID 0x1915, page 0xFF00 usage 1; PIDs 0x2328..0x2339 (18; receivers 0x232A, 0x232B, 0x2335, 0x2336). Port of OpenMouse, not tested on a real
mouse: `verified: false`. VID 0x1915 is shared with Darmoshark (page 0xFF0A): the two are told apart by the collection page.

## Sources
OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: `src/rawm/*.ts`, `src/drivers/rawm/*.ts` (see the header of `rawm.rs`).

## Protocol
64-byte event frames, `0x80|len`; receiver channel 0 uses `0xC0|ch, 0x80|len`. Identity is a JSON record from the 13-byte status query
`[1,13,3,0,0,..]`; settings are a MOUSE_PARAM record (`03 00 15 ...`, CRC16-wrapped when the device reports `crc`) rebuilt whole and written back.
Identify: the status record must contain `cpi` and `cpi_l`; an unknown pid tries the plain channel, then receiver channel 0.

## Sent / never sent
Sent: the status query and the params record (length and CRC checked). Never: sleep, separate X/Y DPI, anything else; 8000 Hz is never written
(a mouse at 8000 Hz gets KEEP).

## Caps
Single DPI (`max_stages 1`; max 42000 known / 8000 basic), rates 125..4000, debounce 0..20, extras lod, motion_sync, angle_snap, ripple, angle_tune
(basic variant: lod only). `family` = `[(0x1915, 0xFF00)]`.

## Open points
Known-model DPI max follows OpenMouse's option list, not a proven per-model limit; the debounce cap 20 is a conservative guess.
Buttons, macros, lighting, profiles left out.
