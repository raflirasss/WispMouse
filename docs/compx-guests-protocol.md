# Other brands on the Fantech report-8 transport (driver `fantech.rs`, `GUESTS`)

Not tested on a real mouse (`verified: false`).

## Sources
OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: src/zaopin/index.ts, src/drivers/zaopin/hid.ts,
src/drivers/gravastar/hid.ts and products.ts, src/scyrox/index.ts, src/drivers/scyrox/hid.ts,
src/teevolution/index.ts, src/drivers/teevolution/hid.ts.

## What is taken
Reached only through the family path: collection FF02 / usage 2 with 17-byte reports on VID 3554, or a listed Fantech
id. A mouse is taken only when its USB id, CID and MID all match. Writes: polling 125..1000 Hz, active stage, DPI
records at 0x0C (50..26000 by 50), each read back.

| Brand | PIDs | CID | MIDs |
|---|---|---|---|
| Zaopin | F524 F526 F527 | 7 | 1-6, 11 |
| GravaStar | F54B F575 F548 F577 F576 F549 | 18 | 1-5 |
| Scyrox V8 / V6 | F5F6 F5F7 | 62 | 1, 2, 10-13 |
| Teevolution | F520 F523 F5BB F522 | 14 | any but Fantech's MID 1 |

## Left out
- Above 1000 Hz, above 26000 DPI, stage count, lift-off, debounce, sleep, buttons, macros, light.
- Zaopin Z11 (MID 9, PAW3311 table). Zaopin's answer to ONLINE (08 03) is not shown in OpenMouse: if it refuses,
  the mouse is not opened.
- Scyrox V8S (DPI stages at another address) and AttackShark Compx: F515 / F517 belong to the Vortex driver.
- VGN F2 Master+ (FB56 / FB57): no CID proven. Pulsar and Lamzu: other vendor ids (3710, 373E, 37B0), not this driver.
