# Press Play "Compx" protocol: SPIRIT Pro 3395, IRIS, AERO

Driver: `app/src-tauri/src/driver/compx.rs` (one driver, one `Model` per mouse). Status: **beta** (`verified: false`).
It is built from the official software only. Nobody has tested it on a real mouse yet.

## Sources (static analysis only, nothing was run, no device was touched)

1. **The official Windows app** SPIRITProDSed v1.0.1.3 (2025-10-09) from pressplayid.com. The Inno Setup installer was
   unpacked by hand, never installed. Its HID library `HIDUsb.dll` (x86 + x64) and the Qt app were disassembled with
   Capstone. Nine agents worked on it: six analysts, two adversarial verifiers and one synthesis.
2. **The official Press Play Hub** (hub.pressplayid.com), a WebHID configurator. Its driver bundle was saved as text
   and read, never executed. It has the drivers `spirit-pro-dsed`, `iris` and `aero`, all marked `verified` by
   Press Play. Each spec was extracted and then re-checked by a second agent.
3. The downloaded installer and its unpacked files were **deleted** after the analysis. No Press Play code is
   copied into Wispmouse. This file describes the protocol in our own words.

For the Spirit Pro, sources 1 and 2 agree byte for byte on everything Wispmouse sends. IRIS and AERO rest on the
Hub only. They use the same frames as the Spirit Pro; only the parameters listed below differ.

## Devices

| Mouse | VID | Wired PID | Dongle PID | Interface |
|---|---|---|---|---|
| SPIRIT Pro 3395 Tanjiro | 3554 | F57D | F5D5 | MI_01, collection 05, usage page FF02 |
| IRIS | 3554 | F59A | F53C | usage page FF02 |
| AERO | 3554 | FB36 | FB35 | usage page FF02 |

## Frames

Output and input report ID 8, 17 bytes including the ID, sent with WriteFile and read with ReadFile (no feature
reports):

```
08 cmd 00 addrHi addrLo len data[10] ck        ck = (0x55 - sum(bytes 0..15)) & 0xFF
```

A reply echoes `cmd` and has a valid `ck`. A write is acknowledged by an echo. The official app waits 1 s and tries
up to 5 times. Wispmouse waits 1 s and tries 3 times, waiting at least 8 ms before each write, like the DLL.

| cmd | Wispmouse | Meaning |
|---|---|---|
| 03 | sends | mouse online behind the dongle: reply[6] > 0 |
| 04 | sends | battery: [6] percent (else from millivolts), [7] bit 0 charging, [8..9] mV big-endian |
| 12 | sends | firmware version, reply[6..7] |
| 08 | sends | flash read: addr, len 1..10, data in reply[6..] |
| 07 | sends, settings fields only | flash write: addr, len, data |
| 0A | receives | status event: [6] bit 0 DPI stage changed, bit 6 battery changed |
| 01, 02, 05, 09, 0B, 0C, 0D, 0E, 0F, 11, 14, 16, 18, 1A, 1F, F0 | **never** | handshake, PC-driver flag, pairing, factory reset, VID/PID, descriptor strings, bootloader, MTK mode, profile select, dongle LEDs, long range, dongle ID, serial, CID/MID |

## Settings image (flash bank 0)

Each value is stored as `[v, 0x55 - v]`. DPI stages are `[lo, lo, flags, 0x55 - lo - lo - flags]`.
Wispmouse reads the first 192 bytes (AERO: 256). To change a setting it re-writes only that field (value plus
check), then reads the image back and compares.

| Addr | Field | Notes |
|---|---|---|
| 0 | polling | code 8/4/2/1 = 125/250/500/1000 Hz, 16/32 = 2000/4000 (AERO only). Stored on the dongle only; over the cable the rate is fixed at 1000 Hz |
| 2 | stage count | IRIS 1..5, AERO 1..6 (read only). The Spirit Pro always uses 6 |
| 4 | active stage | 0-based |
| 10 | LOD | 1 = 1 mm, 2 = 2 mm (AERO also has 3 = 0.7 mm) |
| 12 + 4n | DPI stage n | code = dpi/unit - 1, `flags = big?0x11:0 | hi<<6 | hi<<2`, hi = code bits 8..9. `big` (unit 100): IRIS above 4000 (step 200), AERO above 30000 (step 100); the Spirit Pro is never big |
| 169 | debounce | ms: Spirit Pro 0..15, IRIS 0..20, AERO 0..30 |
| 171 | motion sync | 0/1 |
| 173 | sleep | seconds / 10 |
| 175 | angle snapping | 0/1 |
| 177 | ripple control | 0/1 |
| 181 | high-performance mode | 0/1 |
| 183 | high-performance duration | seconds / 10 |
| 185 | sensor mode | 0 = LP, 1 = HP |
| 225, 227 | AERO: kill mode 0/1, scroll debounce 10..100 ms | |

Never written: 2 (count), 6, 8, 179 and anything else in bank 0. Also never written: the DPI colours (44+), the
LED settings (76..82), the button records (96+), the shortcut blocks (0x100+) and the macros (0x300+). Wispmouse has
none of those features for these mice yet.

### Values Wispmouse cannot show (2026-12-15)

- A polling code the model does not offer (8000 Hz on an AERO, or an unreadable pair), a stage beyond the count and
  a DPI record that does not decode are `KEEP` (0) in State: nothing selected, kept as read unless a value is picked.
  A pick is compared with the STORED value, so 1000 Hz over a stored 8000 Hz is written. The whitelist only lets a
  rate this model offers into the polling byte (never code 64). An unreadable debounce still shows the model default
  (0 ms is a real value, there is no KEEP for it); it is only written when another value is picked.
- Over the cable the polling byte is never written: a request's rate is kept there (a preset still applies its other
  fields). The cable limits offer only the stored rate, or none when it is KEEP.
- Battery: percent > 100 with 0 mV is no reading (the last known percent stays), not 0 %.
- A write or read-back that is not answered marks State stale: the next apply reads the image into State and asks to
  apply again; pump re-reads it (every 10 s while unanswered). Only a stage that moved gives the stage popup.
- An id that is plugged in without the FF02 config collection sets `State.error` ("interface konfigurasinya tidak
  ditemukan") instead of a silent absence.

## Left out on purpose

- 8000 Hz polling: never. The Spirit Pro and IRIS stop at 1000 Hz, the stock dongle's limit. The official app's
  2000/4000/8000 buttons are for 4K/8K receivers.
- Buttons, macros, lighting, onboard profiles (cmd 0F), long-range mode (cmd 16).
- The 01 handshake and the 02 PC-driver flag. The official Windows app sends them, the Hub does not need them for
  reads or settings, and their effect on the firmware is unknown.

## Check first on real hardware (read only)

1. The HID descriptor of the FF02 collection has report 8 as input and output, 17 bytes.
2. ONLINE/BATTERY/VERSION and a full image read answer as described here.
3. Only then try one write (one DPI stage), confirm it by reading back, and set `verified: true`.
