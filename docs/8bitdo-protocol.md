# 8BitDo Retro R8 Mouse — receiver 2DC8:5206

Driver: `app/src-tauri/src/driver/eightbitdo.rs` (id `8bitdo`). Not verified on hardware by Wispmouse.

## Transport
Receiver vendor collection usage page 0xFF00 / usage 1, 64-byte unnumbered reports (Windows hands them over with a leading 0).
- mouse: read `01 06 <cmd> 01 [arg]`, write `01 06 <cmd> 04 <payload>`. The receiver acknowledges at once with `21 ..`; the mouse's own
  reply `01 06 <cmd> 11 ..` (write: `.. 14`) follows. Only the ack arrives when the mouse sleeps. A reply is accepted only when
  command and op bit match.
- receiver: `06 <class> <id> 01`, reply `26 <class> <id> 11 ..`. Link = `06 03 0a`, version = `06 02 03`.
- commands: 0x0D polling, 0x12 active DPI (`count slot dpi`), 0x26 lift-off (1/2), 0x28 DPI table per axis (`axis mask 6x u16`).
  Polling reply `count active 00 00 6x u16`; the write carries the rate list 2 bytes later (`count idx 00 00 00 00 6x u16`).

## What Wispmouse offers
Enabled DPI stages (mask bits with DPI > 0) 50-26000 step 50; both axes' tables are written; active stage; polling by Hz looked up
in the mouse's own list (125-4000, never 8000); lift-off lower/higher. No battery (none proven). Whitelist refuses everything else.
Never sent: receiver `06 04 ..` / `06 07 ..` (flash erase / reset), mouse 0x1E and 0x20 (the R8 drops off the receiver), 0x33 (profile wipe),
wheel/edition/handedness writes.

## Sources
- OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: `src/8bitdo/index.ts`, `src/8bitdo/index.test.ts` (captured replies and write frames are unit tests), `src/drivers/8bitdo/hid.ts`, `docs/8bitdo-retro-r8.md`.
- OpenMouse's own sources: 8BitDo Ultimate Software V2 (read statically) and replies captured on a Retro R8 N Edition.
