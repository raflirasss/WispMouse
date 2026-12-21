# HECATE G3M Pro protocol (driver `hecate-g3m-pro`)

Transport: VID 0x320F, `706E` receiver / `706B` wired; collection 0xFF1C usage 0x92, output+input report 4 (63 bytes).
Frame `[sum u16le][cmd][len][offset u16le][status][data]`, sum over bytes 2..63. Engine/Proto driver.
Session: `begin 01` ... `end 02` (receiver asked `AA` first). Profile = 84 bytes at `86*index`, read whole, edited, written
back in chunks (`06`); `29` polling code and `28` active stage also sent. Sensor id must read 13205.

Offers: DPI stages, active stage, polling 125-1000 (2000 reported, never written), debounce 4-12 ms, lift-off, angle snap,
ripple; battery. Family `(0x320F, 0xFF1C)` -> basic caps for unlisted ids after the header check. `verified: false`.

Sources (AGPL-3.0 @7f0c253): `src/hecate/index.ts`, `src/drivers/hecate/g3m-pro-hid.ts`, `docs/hecate-g3m-pro.md`.
Left out: lighting, buttons, macros, firmware/DFU, pairing.
