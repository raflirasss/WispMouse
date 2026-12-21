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
