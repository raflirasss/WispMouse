# Zaunkoenig M3K / M2K (driver/zaunkoenig.rs)

Wired mice, VID 0x0483 (STMicroelectronics; shared with unrelated devices, so **no `family()`**), PID 0xA462 (M3K) and
0xA3CF (M2K). Port of OpenMouse, not tested on a real mouse: `verified: false` for both (`zaunkoenig-m3k`, `zaunkoenig-m2k`).

## Sources
OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: `src/zaunkoenig/index.ts`, `src/drivers/zaunkoenig/hid.ts`; frames checked
against `src/drivers/zaunkoenig/protocol.test.ts` (factory word 0x220F, M3K round trip, M2K 100-DPI step and 2/3 mm LOD,
Full-speed rule): reproduced in the Rust tests. OpenMouse has no capture folder for this brand. The protocol is the public
Zaunkoenfigurator web page.

## Protocol
- Collection: usage page 0xFF00 carrying FEATURE reports 2 and 3.
- Identify (read-only): GET feature 2 = ASCII firmware; must contain `parawizard new v0.8`, else the mouse is left alone.
- Settings: GET/SET feature 3, one little-endian word. Bits 0..8 DPI/step - 1, 9..10 LOD (M3K mm - 1, M2K mm), 11..12 polling
  code (0 = 8000, 1 = 4000, 2 = 2000, 3 = 1000 Hz), 13 USB High-speed, 14 angle snapping, 15 primary button right.
  SET payload `[lo, hi, 0, 0]`; second word 0 = apply (0xFFFF = factory reset, never sent).

## Caps
| | M3K | M2K |
|---|---|---|
| DPI | 50..20000 step 50 | 100..12000 step 100 |
| LOD | 1 / 2 / 3 mm | 2 / 3 mm |
| polling | 1000 / 2000 / 4000 | same |
Single DPI value (`max_stages 1`), extras `lod`, `angle_snap`; no battery, buttons, macros, light. `limits.rates_hz = [1000]`
while the mouse is on USB Full-speed.

## Safety
Whitelist = a word this model takes, same USB speed and same primary button as the mouse reports, never a new 8000 Hz code,
control word 0. One write, read back; a different read-back writes the old word again.

## Left out
Factory reset (0xFFFF), 8000 Hz, USB speed switch (the mouse re-enumerates), primary-button swap (not a mouse setting
Wispmouse owns), rate 8000 shown as "keep" (`rate_idx 0`) when the mouse already runs it.
