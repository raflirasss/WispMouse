# Redragon M933-ULT

CompX report-8 flash protocol, OM76 sensor, shared vendor id `0x3554`. Driver: `app/src-tauri/src/driver/redragon_m933.rs`
(`redragon-m933`, unverified: no hardware test by Wispmouse).

## Identity

| Path | VID:PID | Wispmouse |
| --- | --- | --- |
| 2.4 GHz receiver | `3554:FB35` | opened after cmd `0x01` answers CID `0x17` / MID `0x2F` |
| USB cable | `3554:FB36` | never opened |

Both ids are also used by the Vortex Ignix Xtreme and the Press Play AERO (`NEVER_OPENED` in `device.rs`). On the
receiver CID/MID tells the M933-ULT apart. On the cable the M933-ULT does not answer cmd `0x01`, so nothing proven does.

## Frames

Output report 8, 16 bytes `cmd 00 addrHi addrLo len data[10] ck` with `ck = 0x55 - (8 + sum of the 15 bytes before)`;
answers as input report 8 on the same collection (`0xFF02` / 2), byte 2 = status. Commands used: `01` identify,
`04` battery, `07` flash write, `08` flash read, `12` firmware.

Flash fields carry their own check byte (`0x55 - sum`): polling `0` (125..4000 Hz offered), stage count `2` (read only),
active stage `4`, lift-off `10` (1 / 2 mm), DPI records `12 + 4n`, debounce `169`, motion sync `171`, sleep `173`
(10 s units), angle snapping `175`, ripple `177`, performance `185`.

OM76 DPI: 10..10000 step 10, 10100..30000 step 100, 30200..45000 step 200.

## What Wispmouse does with it

Reads and writes the fields above, reads back, rolls back on mismatch. 8000 Hz (code 0x40) was seen on the real mouse. Not offered: buttons, macros, lighting,
profiles, lift-off code 3 (height unknown), angle tuning, pairing, reset.

## Sources

OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: `docs/redragon-m933-ult.md`, `src/redragon/m933-ult.ts`,
`src/drivers/redragon/m933-ult-hid.ts`, `src/lamzu/atlantis.ts`, `src/drivers/lamzu-atlantis/hid.ts`.
