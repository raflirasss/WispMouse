# G-Wolves XVI / XVI-new protocol (driver `gwolves-xvi`)

Transport: VID 0x33E4, one unnumbered 64-byte feature report (id 0). Reply status byte 0: 0xA1 ok, 2 asleep, 0xA0 receiver
only; echo at byte 5 (frames) or byte 2 (legacy). Frames: `[0,0,2,len,class,cmd,data]` (old DPI/firmware/sleep),
`[0,len,cmd,wireless,data]` (old rest), new protocol: every request is a frame with the profile byte.
50 product ids are listed (`PRODUCTS`); old/new, wired/receiver and 0.7 mm lift-off step come from OpenMouse `products.ts`.

Offers: DPI stage values, polling 125-1000 (1K receivers) or up to 4000, lift-off, sleep, debounce (first timing),
Motion Sync, angle snap, battery. Active stage write only on the new protocol. `verified: false` (OpenMouse verified Fenrir,
HTX Mini, HSK Pro, HT-S ACE; Wispmouse not yet).
No `family`: nothing proven names a safe usage page for unlisted ids.

Sources (AGPL-3.0 @7f0c253): `src/drivers/gwolves/xvi-hid.ts`, `xvi-new-hid.ts`, `products.ts`, `docs/gwolves-devices.md`.
Left out: 8000 Hz, XVI:0 report-8 generation (HTX Ultra, HTS Plus Pro magnetic), buttons, firmware.

## XVI 0 generation (HTX Ultra and family) — `driver/gwolves_hs.rs`

Collection usage page 0xFF02, 16-byte output/input report 8: `[cmd, status, addrHi, addrLo, len, data[10], ck]`,
`(8 + sum of the 16 bytes) & 0xFF == 0x55`. Commands used: 0x01 handshake (model id in byte 10), 0x04 battery,
0x07 write, 0x08 read, 0x12 firmware. Image: polling 0x00, stage count 0x02, active stage 0x04, lift-off 0x0A
(3 low, 1 medium, 2 high), DPI stages from 0x0C (4 bytes each). Scalars are `[v, 0x55 - v]`.

USB ids (VID 33E4): 5618 5219 5418 4718 4719 5619 5419 3619 2719 4219 2619 3519, shared receiver 3854.
Written: a DPI stage value, polling (up to 4000 Hz), lift-off. Left out: stage count/switch, debounce, sleep,
motion sync and other flags (OpenMouse never writes them), buttons, magnetic triggers and calibration, 8000 Hz.
Not tested on hardware.

Sources: OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: src/gwolves/index.ts, src/drivers/gwolves/hid.ts,
src/drivers/gwolves/products.ts
