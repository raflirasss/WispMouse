# Ninjutso protocol (driver `ninjutso`)

Current (093A: E010/EB02 Sora V3, E020/EA01/EB01 TEN / TEN AIR): feature report 6, 15 bytes `[cmd,0,0,1,0,nargs,profile,args]`,
value at byte 8 of the reply (report id at byte 0). DPI writes wrapped in control report 3 (pause/resume). V3 DPI is direct
(1-45000), TEN is 50-step (up to 30000).
Legacy Sora V2 (1915: AE11-AE16 wired, AE1C/AE8C/AE8A receivers): report 5 (31 bytes) single commands, report 4 (703 bytes, 73 on
"Sora V2 8K") settings block with byte-sum checksum.

Offers: DPI stage values, active stage, polling 1000 (legacy 1K) / up to 4000, lift-off, Motion Sync, system mode, HyperClick,
Slam-Click, optical engine (V3), sleep (current), battery. `verified: false`; no family (listed ids only). The usage page is not stated
by OpenMouse: collections are matched by feature-report length on pages 00FF/FF00/FF01/FFA0.

Sources (AGPL-3.0 @7f0c253): `src/ninjutso/index.ts`, `src/drivers/ninjutso/hid.ts`.
Left out: 8000 Hz, angle tuning, receiver lighting, stage count, firmware.
