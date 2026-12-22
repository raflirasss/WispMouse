# Keychron (driver/keychron.rs)

VID 0x3434, Keychron Launcher protocol (usage page 0xFFC1 usage 1). 57 product ids plus 8 receivers. `verified: false`.

## Sources
OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: `src/drivers/keychron/mouse-8k-hid.ts`, `src/drivers/keychron/launcher-mouse.ts`,
`src/keychron/index.ts`.

## Protocol
Output 0xB3 `[06]` -> input 0xB4 status. Output 0xB5 (20 bytes) -> input 0xB6: `02` version, `03` mouse behind a receiver,
`40` DPI, `41` polling (existing gears only), `42` sensor options, `43` debounce. `[E4, code, cmd]` = refused.
Every write is read back; old values are written again on a mismatch.

## Offered
DPI (up to 5 stages), active stage, polling up to 4000 Hz from the mouse's own gears, debounce 0..20 ms, scroll
direction, LOD (2-bit codes), motion sync, angle snapping, ripple, battery. A receiver whose mouse is not named gets no
sensor options. Separate X/Y DPI firmware: DPI read-only; separate polling sets: polling read-only.

## Other Keychron families
- **1K** (in keychron.rs): feature report 0x51, page 0x8C; same settings packets as the Launcher.
- **4K and Nordic 8K** (keychron_hs.rs): page 0xFF0A, 64 byte reports with checksum 0xA1 - sum. Writes stay in the
  mouse's memory until "Simpan permanen di mouse" sends the save command.
- **Nape Pro** (keychron_nape.rs): raw HID page 0xFF60, `A7` commands; DPI stages, polling, battery.

## Left out
Buttons, lighting, profile switch, sleep, angle tuning, layers, 8000 Hz. On the Launcher mice, level-style LOD.
