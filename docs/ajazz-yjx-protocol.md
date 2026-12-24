# AJAZZ AJ199 / AJ139 / AJ179 (driver/ajazz_yjx.rs)

VID 0xA8A4 (cable) / 0xA8A5 (receiver), PID 0x2266; some models also 0x2255 (shared with Spirit, NOVA, ATLAS Lite and
Noir, so there only when the product name is an AJAZZ one). Collection page 0xFF01 usage 0x10, report id 0, 64 bytes.
`verified: false`: not yet run on a real mouse.

Sources, read only: the official web configurator https://ajazz.yjx2012.com (protocol "A"), and for the AJ199 Max
https://github.com/xcvbn13/aj199-max-carbon-fiber-linux v0.1.8 (MIT), which its author ran on that mouse. Both give the
same frames.

## Frames (first byte 0x55, replies 0xAA)

| What | Frame |
| --- | --- |
| Firmware id | `55 52 01 00 1A`, reply [8] = 0 when asleep, else 14 digits at 9 |
| Version | `55 03`, digits at 23..25 |
| Battery | `55 30 A5 0B 2E 01 01 01`, percent [8], charging [9] |
| Read settings | `55 0E A5 0B 30 01 01 01` |
| Write settings | `55 0F AE 0A 30 01 01 01 00` + the fields at the offsets of the reply |
| Light | `55 21 00 00 03 00 00 00 00 00 <mode>`, then a settings write with the same mode |
| Read buttons | `55 08 A5 0B 20`, six 4-byte records at 8 |
| Write buttons | `55 09 A5 22 20 00 00 00` + six records, wheel `21 38 01 00 21 38 FF 00` at 32, `21 61 00 00` at 52 |
| Macros | `55 0D 00 ck len off off 00 data`, then `55 10 A5 22 00 00 00 05` (as Noir) |
| From the mouse | `AA FA` with [8] = 0x10: stage [9], rate code [10] |

Settings offsets: light 9, rate code 10 (1..4 = 125/250/500/1000), stage count 11, active stage 12, 6 x DPI u16 LE 13,
scroll 48, LOD 49 (1/2 mm), sensor 50 (0x01 angle snapping, 0x10 ripple, 0x20 Motion Sync), debounce 51 (0..20 ms),
sleep 52 (minutes, 0 = never), eSports mode 53, wake / Bluetooth sleep 54 and 55.

Macro button: `70 slot count type`; type 0 = count times, 2 = while held, 3 = until another key, 4 = until the same key.

## Models

The firmware id picks the model, its highest DPI and what the page offers. A mouse with another id is not controlled;
the error (also in the mouse report) names the id.

| Id | Model | Max DPI | Debounce, LOD, eSports | Light |
| --- | --- | --- | --- | --- |
| 20250830111206 | AJ199 Max (PAW3395) | 32000 | yes | colours |
| 20250902185606 | AJAZZ Mouse (PAW3311) | 24000 | no | colours |
| 20261203105606 | AJAZZ Mouse (PAW3315) | 36000 | no | colours |
| 20250903170105 | AJ139 V2 MC | 24000 | no | no |
| 20260924151905 | AJ139 V2 MC (PAW3315) | 36000 | no | no |
| 20261126113605 | AJ139 V2 GT | 32000 | no | effects |
| 20251009180436 | AJ139P V3 MC | 24000 | no | no |
| 20260313140122 | AJ139P V3 NEO | 32000 | no | no |
| 20251008133336 | AJ139P V3 MAX | 32000 | yes | no |
| 20251010140336 | AJ139P V3 MC Lite | 12000 | no | no |
| 20260123135105 | AJ139P V2 NEO | 36000 | yes | no |
| 20251226101006 | AJ179P V3 MC | 24000 | no | no |

## Left out

- Wake on movement / wheel and Bluetooth sleep. For "AJAZZ Mouse" the page hides the wake switch and reads it from one
  byte but writes it to another. The bytes always go back as read.
- Polling over the cable: the page shows a fixed 1000 Hz there.
- Left button; the DPI button except on the AJ139 V2 MC (as on the page).
- Reading macros back: not reliable. Firmware update, pairing, factory reset and macro reset: never sent.
- Protocol "C" models (AJ039 V2/V3, AJ139 AI SE, AJ159 V2 SE, T1): another protocol, not read.
