# Press Play Spirit Pro 3395 (Tanjiro), IRIS and AERO: buttons, shortcuts and macros

Mice: 3554:F57D / F5D5 (Spirit Pro, cable / receiver), F59A / F53C (IRIS), FB36 / FB35 (AERO), Compx chip. Code: `app/src-tauri/src/driver/compx_keys.rs`, a pure
codec: it turns flash bytes into the app's button codes and back, and never talks to a mouse.

Nothing here has been tried on a real mouse. Other Compx mice (ATK, VXE, ...) have not been checked.

The tables were worked out for the Spirit Pro. The Hub's `iris` and `aero` drivers use identical functions for all of
it (see [spiritpro-protocol.md](spiritpro-protocol.md)); only their button lists are shorter. There is no second source
for those two mice.

## Sources

Both are official and were read as text; neither was run.

| Short name | What |
|---|---|
| Hub | Press Play Hub web app, driver `spirit-pro-dsed` (bundle `useDevices-BdE2awtr.js`) |
| exe | Windows app: `SPIRITProDSed.exe`, `HIDUsb.dll` and its language XML files |

The two agree on every encoding below, so no case had to be refused because of a conflict. Differences are listed at
the end.

## Transport

Report 8, 17 bytes: `08 cmd 00 addrHi addrLo len data[10] ck`, `ck = 0x55 - sum(bytes 0..15)`. Command 07 writes flash,
08 reads it, at most 10 bytes at a time. This part is in `compx.rs`.

Every check byte below is also `0x55 - sum` (mod 256) of the bytes named.

## Memory map

| Address | Size | Content |
|---|---|---|
| `0x60 + 4*key` | 4 | button record, key 0..5 = left, right, middle, back, forward, DPI |
| `0x100 + 0x20*key` | up to 20 | shortcut block: what a keyboard or media button sends |
| `0x300 + 0x180*slot` | up to 383 | macro block, slot 0..7 |

## Button record: `[type, p1, p2, ck]`

| Record | Action | Code in the app |
|---|---|---|
| `00 00 00` | off | `00 00 00 00` |
| `01 m 00` | click, m = 1 left, 2 right, 4 middle, 8 back, 16 forward | `20 m 00 00` |
| `02 01 00` | next DPI stage | `21 55 00 00` |
| `02 02 00` / `02 03 00` | DPI up / down | `F0 01 01 00` / `F0 01 02 00` |
| `0B 01 00` / `0B 02 00` | scroll up / down | `21 38 01 00` / `21 38 FF 00` |
| `03 01 00` / `03 02 00` | scroll left / right | `C0 03 01 00` / `C0 03 02 00` |
| `04 i n` | fire key: click every i ms, n times (0 = while held) | `C0 04 i n` |
| `07 00 00` | next polling rate | `C0 07 00 00` |
| `08 00 00` / `08 01 00` | all lights / DPI light on and off | `C0 08 00 00` / `C0 08 01 00` |
| `09 00 00` | next profile | `C0 09 00 00` |
| `05 00 00` | keyboard or media, see the shortcut block | `10 mods key 00` / `30 lo hi 00` |
| `06 slot n` | macro, n = 1..250 times | `70 slot n 00` |
| `06 slot FE` | macro while the button is held | `70 slot 01 02` |
| `06 slot FD` | macro until the same button is pressed again | `70 slot 01 03` |
| `06 slot FF` | macro until any button is pressed | `70 slot 01 04` |

A code that starts with `C0` is the mouse's own record. Only those in `ACTIONS` can be chosen. That list is the Hub's
button list (40 entries); for the fire key it holds the Hub's five presets: 20, 50 and 100 ms while held, and 2x and 3x
at 50 ms. The exe accepts i = 10..255 and n = 0..3. That i is in milliseconds comes from the Hub alone.

The Hub marks the profile switch (`09`) as unconfirmed, but the exe writes the same bytes (handler 0x460734).

### Shown as "Kustom", never written

- `0A v 00` DPI lock and `08 03` / `08 04` light strip: only the exe has them.
- Fire key values other than the five presets.
- A macro slot above 7.
- A `05` record whose shortcut block was not read, is damaged, or is not one the codec would write itself.
- A record with a wrong check byte.

The codec returns these as `C0 type p1 p2`; with a wrong check byte the type gets its top bit set (`C0 81 ..`), so it
cannot be mistaken for a button that can be chosen. Left unchanged, such a button is skipped when writing. Putting this
code on another button is an error.

## Shortcut block: `[n, n * event, ck]`

`n` = 2..6 events. One event is `[flags + kind, value lo, value hi]`, flags `80` = press, `40` = release.

| Kind | Value |
|---|---|
| 0 | modifier mask: 01 LCtrl, 02 LShift, 04 LAlt, 08 LWin, 10 RCtrl, 20 RShift, 40 RAlt, 80 RWin |
| 1 | HID keyboard usage, 4..223 |
| 2 | HID consumer (media) usage |

- All keys are pressed in order (modifiers first, lowest bit first), then released in reverse. At most 3 keys.
- The check byte covers all bytes before it.
- Media usages offered by both sources: 183, CD, B5, B6, B7, E2, E9, EA, 18A, 192, 194, 221, 223, 224, 225, 226, 227, 22A
  (hex). Others are refused.

Examples:

```
Ctrl+A      04 80 01 00 81 04 00 41 04 00 40 01 00 C5
Volume up   02 82 E9 00 42 E9 00 BD
```

## Macro block

| Offset | Content |
|---|---|
| 0 | name length, 1..30 |
| 1..30 | name, ASCII, filled up with FF |
| 31 | n, number of events, 2..70 |
| 32 + 5*i | event: `[flags + kind, value lo, value hi, delay hi, delay lo]` |
| 32 + 5*n | check byte over bytes 31 .. 31 + 5*n |

- Kinds: 0 modifier mask and 1 keyboard usage as above, 4 mouse button mask (1, 2, 4, 8, 16).
- Delay: milliseconds after the event, 0..65535, high byte first (the values in a shortcut are low byte first). The unit
  comes from the Hub alone; the exe does not show it.
- At least one event must be a press.
- A block that starts with `FF FF FF FF` is empty.
- As in the Hub, the name is trimmed, characters outside ASCII become `?`, and an empty name becomes `macro`.

Example, "Copy" (Ctrl down 10 ms, C down 20 ms, C up 10 ms, Ctrl up):

```
04 43 6F 70 79 FF*26 04  80 01 00 00 0A  81 06 00 00 14  41 06 00 00 0A  40 01 00 00 00  99
```

## Writing

- Order in the Hub: macro blocks, then button records, then shortcut blocks. `button_writes` already returns records
  before shortcuts; call `macro_writes` first.
- At most 10 bytes per write, never across a 256-byte page.
- The codec returns only the chunks that differ from what was read. A block that was not read is written completely.
- The left button is locked: changing it is an error. This is the app's rule, not the mouse's.
- `write_allowed` is the whitelist check for `compx.rs`.

### The macro handshake

Around a macro upload, and only there, the Hub sends command 01 (challenge), then 02 with value 1, and 02 with value 0
when it is done. Buttons and shortcuts are written without it. `compx.rs` sends the same frames around a macro upload.
Whether the mouse would store a macro without them is not known.

## Where the sources differ

| Topic | Hub | exe | Codec |
|---|---|---|---|
| Splitting a block | cut at 256-byte pages | always 10 bytes, may cross a page | like the Hub; the stored bytes are the same |
| Button record with a wrong check byte | shows all buttons as factory default | shows that button as off | that button is "Kustom" |
| Clearing a shortcut block | never | writes `00 FF` | never |
