# Angry Miao Infinity .100 / AM30 (driver/angrymiao.rs)

VID 0x3151, cable 0x402A, receiver 0x5007 (shared with GearHub; nothing is sent unless the product name says Angry Miao, then told apart by the device id). `verified: false`.

## Sources
OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: `src/angry-miao/am30.ts`, `src/angry-miao/shared.ts`, `src/drivers/angry-miao/am30-hid.ts`.

## Protocol
Page 0xFFFF usage 2, feature report 0, 64 bytes, byte 7 = 255 - sum(bytes 0..7). Identity `8F` = 2222. `D3`/`53` options,
`D4`/`54` DPI, `D6` battery. Receiver: `F6 05`, `F7`, `FE 40`, request, `F7`, `FC`, read. Writes are read back; old blocks
are written again on a mismatch.

## Offered
DPI of each stage (50..30000), active stage, polling 125..8000 (8000 = 129, seen on a real Infinity.100), debounce 0..30 (raw bytes per rate), LOD, motion sync,
angle snapping, ripple, battery.

## Never sent / left out
Key matrix, lighting, profile change, turbo mode, sleep, stage count, firmware, Bluetooth (0x402C).

## AM35 and AM30 R2 (driver/angrymiao_am35.rs), read only
Sources: `src/angry-miao/am35.ts`, `src/drivers/angry-miao/am35-hid.ts`. VID 0x0E8D (0880, 0703, 0881, 0704) and 0x35A1
(0035). Airoha RACE frames over feature report 0x14, else output 0x06 / input 0x07. Upstream keeps these read-only until
an owner confirms them, so nothing is written here: DPI stages, active stage, polling, debounce, battery are shown.
Behind a receiver the vendor app's link-type selection (`2CB2`) is sent before the mouse is read.
