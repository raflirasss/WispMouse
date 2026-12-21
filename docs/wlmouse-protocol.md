# WLMouse Beast X 4K protocol (driver `wlmouse-beast-x-4k`)

Transport: 36a7:a887, output+input report 4 (63 bytes), no feature report. `[crc16 modbus of 2..31 le][cmd][len][addr le][status][data<=24]`.
Commands: 01 open, 02 close, 05 read, 06 write. Active profile = byte at address 0; its 0x75-byte block is at `profile<<7`.
Edits are read-modify-write: only changed 24-byte chunks are written inside open/close; lighting and PC-clock bytes are written back as read.

Offers: 1-8 DPI stages, active stage, polling 125-4000, lift-off 1/2 mm, sleep 30/60/300 s, debounce 0-12, motion sync,
slam click prevention, high mode (off above 1000 Hz). `verified: false`. The collection's usage page is not stated by OpenMouse,
so it is matched by shape (in 64, out 64, no feature) on pages 0xFF00..0xFF03.

Sources (AGPL-3.0 @7f0c253): `src/wlmouse/beast-x-4k.ts`, `src/drivers/wlmouse/beast-x-4k-hid.ts`, `src/drivers/wlmouse/hid.ts`.
Left out: all other WLMouse models (compx protocol, see hand-over), 8000 Hz.
