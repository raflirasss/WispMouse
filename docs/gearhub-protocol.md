# GearHub mice (driver/gearhub.rs)

VID 0x3151. Port of OpenMouse, not tested on a real mouse: `verified: false`.

## Sources
OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: `src/gearhub/index.ts`, `src/gearhub/ry6601.ts`, `src/drivers/gearhub/hid.ts`,
`src/drivers/gearhub/ry6601-hid.ts`.

## Ids
| PID | link | command set |
|---|---|---|
| 0x402D, 0x5007 | 2.4 GHz receiver | V5 |
| 0x4026 | cable (max 1000 Hz) | V5 |
| 0x5043 / 0x5045 | cable / receiver | RY6601 |

0x4026 and 0x402D are shared with the Press Play SPIRIT Pro 3950 (`spiritpro8k.rs`, listed first). A product string
containing "SPIRIT" is never opened by this driver. `family` = `[(0x3151, 0xFFFF)]`.

## Protocol
Feature report 0, 64 bytes, byte 7 = 255 - sum(bytes 0..7). Receiver: `F6 05` select, `F7` poll until ready, request, `FC`,
read. Identity: `8F` -> device id (bytes 1..5).
V5: `D3`/`53` settings block, `D4`/`54` DPI table. RY6601: `9F` all settings, `90` DPI, `08` rate, `04` debounce, `10` DPI,
`12` angle snapping, `13` ripple. Every write is read back; a mismatch puts the old values back.

## Models
AJ159 Apex, AJ179 PRO, Lingbao M5 Pro, Attack Shark R2 / R3 / X3 Pro, XINMENG M3. Unknown V5 id: DPI, polling, debounce
only (DPI max 26000). Unknown RY6601 id: read-only (OpenMouse refuses writes too).

## Never sent / left out
Key matrix writes (buttons), sleep, stage count, colours, profile change, reset, pairing, firmware. 8000 Hz (code 129) only for R2 (1893) and AJ179 PRO (1851) on receiver 402D, both
seen on a real mouse, and AJ159 Apex (1755) on 5007, read at 8000.
Bluetooth (0x402C, 0x503C; input/output report 6) is not handled.
