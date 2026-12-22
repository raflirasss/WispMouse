# WALLHACK M-001 protocol (driver `wallhack-m001`)

3879:1110, collection 0xFF1C usage 0x92, output+input report 4 (63 bytes). Frame `[0,0,cmd,len,addrLo,addrHi,0,data]`;
reply repeats the command, value from byte 7. A4 reads the flash function area, A5 writes it, BC reads versions.

Offers: one DPI value (record at 77, written only while stage 1 is active; other record bytes kept), polling 125-4000,
lift-off 0.7/1/2 mm, Motion Sync, angle snap, ripple, sensor scan mode, sleep. Family `(0x3879,0xFF1C)` -> basic caps.
`verified: false`.

Sources (AGPL-3.0 @7f0c253): `src/wallhack/index.ts`, `src/drivers/wallhack/mouse-hid.ts`.
Left out: keyboard, debounce and battery (OpenMouse marks them unproven), buttons, macros, lighting, curves, sensor angle,
reset, pairing, rates above 4000 Hz.
