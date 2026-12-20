# SPIRIT Pro 3950 and Smokey Black: protocol

Drivers: `app/src-tauri/src/driver/spiritpro8k.rs` (settings, light, profiles, flow) and `spiritpro8k_keys.rs` (buttons
and macros). Source: the official Press Play Hub web bundle (`useDevices-*.js`, classes `pC` = v1 and `xT` = v2), read as
text, never run. **Not tested on a real mouse yet** (`verified: false`).

| | SPIRIT Pro 3950 (v1) | Smokey Black (v2) |
|---|---|---|
| caps id | `spirit-pro-8k` | `spirit-pro-8k-v2` |
| cable / dongle | 3151:4026 / 3151:402D | 3151:503A / 3151:503D |

**Shared ids:** 3151:4026 / 402D are also Inno X3 (cable) and Inno X2 (dongle), with the same RongYuan protocol. The
Hub filters on VID/PID only; it reads a product id from GET_INFOR (reply bytes 1..2) but never checks it, and the
SPIRIT's real value is not known (the Hub's demo says 2843). So Wispmouse opens a v1 path only when its HID product string
contains "SPIRIT" (and not "INNO"); otherwise `connect` returns Absent before `Device::open`, with no frame sent
(`named_spirit`, test `shared_ids_open_only_a_spirit`). Not checked on a real mouse: the SPIRIT Pro 3950's own product
strings, cable and dongle. If the dongle carries another name, it is not opened until that name is proven.

Feature report 0, 64 bytes, on usage page 0xFFFF usage 2. Byte 7 = `~sum(bytes 0..6)` when the command is below 0xF0.
**The command sets differ and must never be mixed: 0x02 is "set profile" on v2 and "factory reset" on v1.**

## Commands

| What | v1 | v2 |
|---|---|---|
| settings block | get D3, set 53 (whole block) | get 9F, one command per field |
| DPI + stage colours | get D4 `[profile]`, set 54 | get 90 `[profile]`, set 10 |
| profile (0..7) | byte 8 of block 53 | 02 `[p]` |
| standby 2.4 GHz / Bluetooth, u16 LE seconds | block bytes 44 / 40 | 06 `[lo,hi]` / 07 `[lo,hi]` (block 11 / 13) |
| key debounce 0..10 | block byte 10 | not offered by the Hub |
| angle tune -90..90, signed byte | none | get 98 (reply byte 1), set 18 `[v]` |
| button map | get D0 `[profile]`, set 09 x2, one key 50 | get 81 `[profile,1]`, set 01 x2, one key 00 |
| macro slot 0..7 | get 96 `[slot,part]`, set 16 | get 83 `[slot,part]`, set 03 |

Stage colours: DPI block bytes 40..57, RGB per stage.

## Button map

Raw 64-byte reply without header: 16 records of 4 bytes. 0 left, 1 right, 2 middle, 3 forward, 4 back, 5 DPI, 14 wheel up,
15 wheel down. Records 12 and 13 are always `01 00 F9 01` and `01 00 F9 FF`; a reply without them is damaged and nothing is
written then (the Hub would write the factory map).

| Record | Action |
|---|---|
| `01 00 F0..F4 00` | left, right, middle, back, forward |
| `01 00 F5 01/FF` | wheel up / down |
| `00 00 00 00` | off |
| `00 00 k 00`, `00 00 k1 k2`, `00 k1 k2 k3` | keyboard, modifiers are E0..E3 |
| `03 00 lo hi` | media key |
| `14 00 00/01/02 00`, `14 C8 04 00` | DPI cycle / + / -, sniper |
| `02 00 81/82/83 00` | power / sleep / wake |
| `09 mode slot 00` | macro: 0 once, 1 until pressed again, 2 while held (not on the wheel) |

v1 frames: `09 profile 40 00 00` with records 0..5 at 8 and 12..13 at 56, then `09 profile 40 00 01` with 14..15 at 8.
Records 6..11 have no place in it, so a v1 that holds something there is not written. v2 frames: `01 profile 0` with the first
56 bytes, `01 profile 1` with the last 8. Macro records are sent once more on their own, as the Hub does.

## Macros

`01 00`, then per event `code, 80|delay` (press) or `code, delay` (release) for 1..127 ms, or `code, 80/00, lo, hi` for other
delays. Mouse buttons are F0..F4. Ends with `00 00`. At most 63 events and 256 bytes, sent in parts of 56 bytes
(`cmd slot part 38 last`), read in parts of 64. The slot has no profile in its command, so profiles may share the macros:
not known.

## Rules in the driver

- Before a change the profile in the mouse must be the one on screen. The original goes to `mouse-backup` first (once per
  profile). Every write is read back; a failed button, macro or colour write is put back.
- Over the dongle the receiver can answer with its own status. Such a reply is not taken for a button map or macro.
- A v1 that stores 8000 Hz cannot switch profile or change a setting in block 53 until another rate is picked: the block
  carries the rate, and 8000 Hz is never sent.

## Official features left out

- 8000 Hz and the 8K activator; factory reset.
- The left button stays a left click (the Hub allows changing it).
- Number of DPI stages (the Hub can change it; the app does not support that yet).
- Macro play count: the Hub itself always writes 1.
- v1 bytes 14..16 (double click, wheel and button debounce), 50..51 (X/Y sensitivity), v2 bytes 9..10: no unit or no control
  proven in the Hub.
- Standby is a list (30 s to 60 min) instead of every second in 0..3600; another stored value stays as it is. 0 is left out:
  what it does is not proven.
