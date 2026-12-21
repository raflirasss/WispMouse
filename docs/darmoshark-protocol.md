# Darmoshark dms_v2 (driver/darmoshark.rs)

VID 0x1915, page 0xFF0A usage 1, 64-byte unnumbered reports; 15 mouse PIDs, receivers 0x0801 / 0x0805 (route bit 0x40). Port of OpenMouse,
not tested on a real mouse: `verified: false`. Shares VID 0x1915 with RAWM (page 0xFF00).

## Sources
OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: `src/darmoshark/*.ts`, `src/drivers/darmoshark/*.ts` and its protocol doc; the doc's byte fixtures
are decoded in the Rust tests.

## Protocol
Checksum byte 63 = `0xA1 - sum[0..62]`. Commands: VERSION, STATUS, READ/WRITE_SENSOR, READ/WRITE_SYSTEM, SAVE. Identify: status reply with paired VID 0x1915.

## Sent / never sent
Sent: version/status reads, sensor/system reads and writes with checked fields, SAVE only from `save_to_mouse`. System code 6 (8000 Hz) only when the
mouse already runs it. Never: profile or button writes, sleep timeouts (kept as read), Esports/Overclocked power bytes (stored raw, written back unchanged).

## Caps
5 stages (editable on known models), DPI limit 30000 / 40000 by model, rates 125/500/1000/2000/4000 (limited by the status `max_rates`), debounce <= 20,
extras lod 0/1/2, motion_sync, angle_snap, ripple, angle_tune. `settings_volatile` + `save_permanent`. `family` = `[(0x1915, 0xFF0A)]`.

## Open points
OpenMouse's doc sensor fixture has byte 8 = 02 which contradicts its own text, so the bytes are kept raw. Buttons, macros, lighting, profiles left out.
