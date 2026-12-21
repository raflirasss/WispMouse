# moddoMOUSE (moddo.io) — VID 0x2FE3

Driver: `app/src-tauri/src/driver/moddo.rs` (id `moddo`). Not verified on hardware by Wispmouse.

## Transport
HID vendor collection, usage page 0x00FF, usage 1 (older firmware: usage 2). `2FE3:0001` = 2.4 GHz dongle, `2FE3:0002` = cable.
Feature reports only:
- `0x02` config, 11 bytes: `polling u16le | lift u8 | dpiX u16le | dpiY u16le | invert/swap u8 | angle i16le | deepSleep u8`.
  Written whole (read-modify-write, the last 4 bytes are kept as read). The firmware applies it fire-and-forget, so the
  driver re-reads up to 5 times (60 ms apart) before judging; a sleeping wireless mouse answers zeros and is "not ready".
- `0x03` firmware: bytes 0-3 dongle, 4-7 mouse (major.minor.patch.build); a non-zero dongle version = on the receiver.
- `0x04` battery: `[percent, _, status, flags]`, status 0x44 charging; flag bit 0 = a cell is present.

## What Wispmouse offers
DPI 50-26000 step 50 (one stage, X = Y written), polling 125/250/500/1000, lift-off 1 mm / 2 mm. Whitelist = the config
report with exactly those values. Never: firmware, pairing, buttons.

## Family
`Driver::family` = (0x2FE3, 0x00FF). An unlisted id connects only when its HID product string contains "moddo" and the
config report decodes sanely (read-only); caps are BASIC (same settings, "model belum dikenal").

## Sources
- OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: `src/moddo/index.ts`, `src/drivers/moddo/hid.ts`, `src/moddo/protocol.test.ts` (the 11-byte vector `E8 03 01 40 06 20 03 00 FB FF 1E` is a unit test), `docs/moddo-testing.md`.
- OpenMouse notes that the layout mirrors moddoHUB-Web (`js/main.js`, `js/battery.js`, `js/firmware.js`).
