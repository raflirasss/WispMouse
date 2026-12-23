# Incott (G23 V2 family) — VID 0x093A

Driver: `app/src-tauri/src/driver/incott.rs` (id `incott`). Not verified on hardware by Wispmouse (OpenMouse tested a G23V2 Pro).

## Transport
`093A:522C` (2.4 GHz dongle) and `093A:622C` (cable). The mouse has two 0xFF05 collections; only one answers, the engine tries each
(identify = `09 8F 00`). All traffic: 8-byte feature reports on id 0x09, set `0x0N`, query `0x8N`. The reply buffer is shared and
latched, so replies are trusted only when command, sub-command and (DPI) axis byte 8 echo the request.
- `09 8F 00` -> `09 8F 01 <model> <rx> <sensorA> <sensorB> ..`: model 01 Ghero, 02 G23, 03 G24, 06 Zero 29, 08/0E G23V2, 09 Zero 39; `F1` in either sensor byte = PAW3950 (max 45000 DPI), else PAW3395 (32000).
- `09 83` -> `count active`; `09 03 <count> <stage>` selects (count must be what the mouse reports).
- `09 82 <stage> <axis>` -> `wire` u16le at bytes 3-4, `dpi = (wire+1)*50`; `09 02 <stage> <lo> <hi> 00 00 00 <axis 0>` edits one stage.
- `09 81` -> wire in byte 2; `09 01 <wire>`: 3=125, 2=250, 1=500, 0=1000, 6=2000, 5=4000, 4=8000 (8 kHz receiver only).

## What Wispmouse offers
DPI per stage, active stage, polling (cable <= 1000 Hz, dongle <= 4000 Hz, 8 kHz receiver by identity byte 4). Left out: battery (it is an unsolicited input report, not a
feature reply), lift-off (PAW3395/3950 wire tables disagree between OpenMouse sources), debounce, sleep, performance mode, toggles,
receiver LED, buttons, macros, profile index (stores nothing).

## Sources
- OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: `src/incott/index.ts`, `src/drivers/incott/hid.ts`, `src/incott/index.test.ts`, `docs/incott-testing.md`, `captures/incott-8k-wireless/`.
- OpenMouse credits IncottHIDApp (romkazor, MIT) and captures of Incott's own WebHID configurator.
