# VAXEE / ZYGEN protocol (driver `vaxee`)

Transport: VID 0x3057, config collection usage page 0xFF05 usage 1, feature report 0x0E, 63-byte frames
`A5 <cmd> <1 read|2 write> <len> <values>`. Standalone `Driver` (not the budget engine).

Wispmouse offers: DPI per stage (100-26000, step 50, 4 fixed stages), polling 500/1000 (2000/4000 on the fast ids, only in
performance mode), debounce, lift-off, motion sync, performance mode, trajectory; battery. `verified: false`.
Family `(0x3057, 0xFF05)`: an unlisted id connects only when the read of cmd 0x0A answers; it then gets basic caps
(`vaxee-basic`: polling 500/1000 + lift-off).

Writable commands (whitelist): stage 2, dpi 4, debounce 5, poll 7, tracking 8, lod 9, trajectory 0x13.
Never written: stage enable (3), profile (0x14), polling code 5 (8000 Hz). Every write is read back and rolled back.

Sources (OpenMouse mouse-protocol AGPL-3.0 @7f0c253): `src/vaxee/*`, `src/drivers/vaxee/*`.
Left out: 8000 Hz, profile switching, stage enable, firmware.
