# Press Play IRIS v2 NearLink protocol

Driver: `app/src-tauri/src/driver/irisv2.rs`. Source: the driver `iris-v2` in the official Press Play Hub bundle, read
as text and never run. **Not tried on a real mouse yet** (`verified: false`).

| | |
|---|---|
| USB | 363C:EC05 (cable), 363C:EC06 (NearLink dongle), usage page FFA0 |
| Frame | output report 11, 63 bytes: `[op, len, payload[len], 00..]` |
| Reply | `[op, len, status, payload..]`; `12 ..` frames are notifications |
| Timing | 100 ms after every send, 80 ms between reads, 2 s for a reply (macro: 1 s) |

## Commands

| Op | Use | Payload |
|---|---|---|
| 13 | info (firmware, battery, wireless) | none |
| 15 / 16 | read / write the buttons | 6 × 3 bytes |
| 17 / 18 | read / write the config | 30 bytes |
| 19 / 1A | read / write the DPI table | 8 × `[xLo, yLo, ext, R, G, B]` |
| 20 | write one macro chunk | `[slot, chunk, count, count × 5 bytes]` |
| 28 | light | `[3, effect, brightness, speed]` |

Never sent: 14 (sleep), 1B/1C (unknown), 1D/1E (key combinations), 21 (run macro), 22 (DPI stage, second byte unknown),
30 (factory reset), EF (firmware).

## Buttons

Record order in the mouse: left, **middle, right**, back, forward, DPI. WR_BTN always carries all six records.

| Record | Action |
|---|---|
| `01 mask 00` | mouse button: 1 left, 2 right, 4 middle, 8 back, 16 forward |
| `02 n 00` | DPI: 1 next stage, 2 up, 3 down |
| `03 n 00` | tilt: 1 left, 2 right |
| `09 n 00` | wheel: 1 up, 2 down |
| `0A lo hi` | media usage (the 20 in the Hub's list) |
| `0B usage 00` | one key: 4–49, 51–87, 89–99 |
| `0B usage 08` | one modifier: 224–230 |
| `06 slot n` | macro: 1 once, 250 while held, 251 until the same button, 252 until any button |

Types 4 (fire key), 5 (combination) and 8 (profile) exist in the Hub's code, but it does not offer them for this mouse.
Wispmouse shows such a record as "Kustom" and sends it back unchanged. The left button is locked.

## Macros

8 slots, up to 70 events, no wheel events. Event: `[1 down / 2 up, code, kind, delay lo, delay hi]`; kind 0 is a key, 8 a
modifier (224–231), 4 a mouse button (code is the mask above). 10 events per chunk. The mouse answers every chunk; status
0 means accepted.

The Hub has **no command to read a macro**. So:
- A macro counts as saved only when the mouse acknowledged every chunk. The Hub only logs a warning when there is no
  answer; Wispmouse reports an error.
- The old content of a slot cannot be backed up or put back.
- The driver remembers what it sent since the mouse was plugged in. After a restart, giving a second button a macro that
  another button already plays asks the user to save the macros again.

## Light

Config byte 27 is the effect (0 off, 1 static, 2 breathing), byte 28 the brightness (16 / 128 / 255), byte 29 the speed
(1 / 3 / 5). The same three values follow in command 28. The colour of each DPI stage is in the DPI table.

Effect 3 (Stream) is in the Hub's list, but the Hub also marks both models `streamLightSupported: false`. It is not
offered. A mouse that has it keeps it until the user picks an effect, brightness and speed.

## Writing

Buttons, light and macros are written in the Hub's order, after these checks:
1. Read info, buttons, config and DPI table. If the buttons or light differ from what the window shows, nothing is
   written and the window shows the new state.
2. Save buttons, config and DPI table to `mouse-backup/iris-v2-profilx-setting-<time>.json` before the first write.
3. Check every frame against the whitelist before the first one goes out. Config bytes the app does not know must be the
   ones just read.
4. Write, read back and compare. On a failure the old blocks are sent again.

## Not done, and to check on a real mouse

- Debounce is shown but not written: the Hub's list of choices is in a view we do not have.
- The Hub can change the number of DPI stages. Wispmouse keeps the stored number.
- INFO byte 17 is called `profile` in the Hub, which never uses it (`profiles: 0`). Wispmouse ignores it.
- Check: does every macro chunk get an answer? Does a macro of exactly 10, 20, .. events stop there when the slot held a
  longer one before? The frames carry no total, in the Hub either.
