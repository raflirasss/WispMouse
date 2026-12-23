# AJAZZ AJ200 / AJ200P NL AI (driver/aj200p.rs)

VID 0x363C, 22 product ids (cable, 2.4 GHz, and `0xFC..` receiver variants). Port of OpenMouse, not tested here: `verified: false`.

## Sources
OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: `src/ajazz/aj200p.ts`, `src/ajazz/aj200p-products.ts`, `src/drivers/ajazz/aj200p-hid.ts`.

## Protocol
Page 0xFFA0 usage 2; output report 0x0B (127 bytes `cmd len payload`), reply in input report 0x0A/0x0B `cmd len status data`.
`13` info (identify), `17`/`18` settings block, `19`/`1A` DPI table. Writes send the block as read with only offered bytes
changed, are read back, and the old block is written again on a mismatch.

## Offered
DPI per stage (X = Y; PAW3955 1..65000 step 1, others step 50), active stage, polling 125..8000 (per product and link, from the AJAZZ catalogue) (cable and receiver have
their own byte), debounce 0..20, LOD, motion sync, angle snapping, battery.

## Never sent / left out
Key map and macros, profile change, lighting, colours, stage count, ripple strength, sleep, firmware.
DPI above 65000 (the window uses 16 bit). No family match: only the listed ids.
Not ported: AJ139 V2 MC over Bluetooth (OpenMouse only detects it, no settings); NJ07 / NJ08 (VID A8A4/A8A5, which the
Spirit driver takes).
