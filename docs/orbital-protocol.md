# Orbital protocol (driver `orbital`)

1915:080C/080B (Ghost / Pathfinder V2, "dms_v2"), 1915:0747/0746 (Pathfinder V1, "dms"). Collection 0xFF0A usage 1, unnumbered
64-byte output/input reports. `[0]` class (| 0x40 relayed through the receiver), `[2]` command, `[3]` sub (echoed), `[63]` checksum
`0xA1 - sum(0..63)`. Reads: handshake (1,129,1), settings (4,129,1), system (4,131,3, V2). Writes: V2 (4,188,2) sensor/DPI and
(4,144,4) system; V1 (4,181,2), (4,132,4), (4,132,10), (4,134,14).

Offers: 1-5 DPI stages, active stage, polling up to 4000 (V1 1000), debounce 0-30, lift-off, Motion Sync, angle snap, ripple,
performance mode, sleep, scroll direction, battery (receiver). Not saved to flash (the save command is not sent).
`verified: false`; listed ids only.

Sources (AGPL-3.0 @7f0c253): `src/orbital/index.ts`, `src/drivers/orbital/hid.ts`, `host-protocol.js`.
Left out: save-to-flash (needs a save button hook the budget engine lacks), profiles, reset, angle tuning, colours, 8000 Hz.
