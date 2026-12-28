# NOVA Ergo v2 and ATLAS Lite: buttons, macros, profiles

Driver: `app/src-tauri/src/driver/yjx.rs` (ids `nova-ergo-v2`, `atlas-lite`). Both have the Spirit's YJX chip, ids
(A8A4/A8A5:2255) and 64-byte frame; they are told apart by product name (`spirit::yjx_family`).

Source: the official Press Play Hub drivers `nova-ergo-v2` and `atlas-lite` (useDevices-BdE2awtr.js, read as text,
never run). Nothing here has been tried on a real NOVA or ATLAS: both stay `verified: false`.

Frame: `55 cmd type ck data[60]`. ck = sum of the first 50 (NOVA) or 51 (ATLAS) data bytes, except where noted.
Settings fields are described at the top of yjx.rs.

| cmd | type | use | data |
|---|---|---|---|
| 08 | A5 | read buttons | `20 00 00 profile` |
| 09 | A5 | write buttons | `20 00 00 profile`, records |
| 0D | 00 | macro pool chunk | `len offLo offHi 00`, up to 56 bytes; ck fixed 00 |
| 10 | A5 | macro commit | empty; ck fixed 22 |
| 0F | AE | write settings, also the ATLAS profile switch | 60-byte block |

## Buttons

Reply to 08: `AA 08 .. ck 20 .. .. profile`, then 4-byte records. Its ck covers 36 data bytes. A record
`FF FF FF FF` means the button's default, and the Hub writes the default in its place.

- NOVA: one profile (0), 6 records: left, right, middle, back, forward, DPI. A write adds four constant records
  `21 38 01 00`, `21 38 FF 00`, `21 AA 00 00`, `21 61 00 00`; the ck covers 36 bytes, so not the last two.
- ATLAS: profiles 0..4, 8 records: left, right, middle, back, forward, (no such button), wheel up, wheel down.

| Record | Action |
|---|---|
| `20 m 00 00` | click: 1 left, 2 right, 4 middle, 8 back, 10 forward |
| `21 38 01 00` / `21 38 FF 00` | wheel up / down |
| `00 00 00 00` | off |
| `F0 01 01/02/03 00` | DPI + / DPI - / next DPI stage |
| `21 55 00 00` | next DPI stage, the NOVA DPI button's default |
| `10 mods key 00` | keyboard (Ctrl 1, Shift 2, Alt 4, Win 8; HID usage 4-49, 51-99, 224-231) |
| `30 lo hi 00` | media usage (ATLAS: volume +/-, mute, play/pause only) |
| `70 slot count mode` | macro |

Macro play modes differ, so the driver translates them to Wispmouse's:

| Wispmouse | NOVA (`70 slot 00 mode`) | ATLAS (`70 slot count mode`) |
|---|---|---|
| 0 play | 0, once | 0, count 1-255 |
| 2 while held | 2 | 2 (count 1) |
| 3 until the same button | 4 | - |
| 4 until any other button | 3 | 3 (count 1) |

## Macros

10 slots, 200 events each, 0-255 ms per event. One 4224-byte pool holds all slots, with the same layout and frames as
the Spirit (`Mf` / `Nf` in the Hub, `build_macro_pool` in protocol.rs), so about 1040 events fit in total. Saving
replaces the whole pool. 30 ms after every frame. The Hub waits for no answer. The Spirit, on the same chip, answers
every frame with a copy of it (seen on the mouse, 2026-12-27), so the driver waits for one and sends a lost frame again
(`protocol::send_macro`). Whether the NOVA and the ATLAS answer was never seen: when the very first frame gets no
answer, the driver goes on without waiting, as the Hub does.

The Hub has no way to read the pool. So there is no backup and no read-back for macros: macros made in the official
app are lost when Wispmouse saves its own. The settings are read before and after, which only shows that the mouse was
listening.

## ATLAS profiles

Block byte 4 is the active profile (0-4). To switch, the Hub sends the block as last read with bytes 3 and 4 set to
the new profile, waits 50 ms and reads everything again.

Not known: whether the mouse takes the other bytes of that block as the new profile's settings (which would copy DPI
etc. from the old profile) or keeps what that profile had. Wispmouse sends what the Hub sends. The settings of a
profile that is not active cannot be read beforehand. To check on a real mouse.

## Safety in the driver

- Every change starts from a fresh read. On the ATLAS, if the mouse is on another profile than the one shown,
  nothing is written and everything is read again.
- A button write goes out only when it equals the table just read except for remappable buttons set to a choice from
  the table above. Left never changes: the Hub locks it on the NOVA, Wispmouse also on the ATLAS.
- Unknown records are shown as "Kustom" and stay byte for byte.
- Before the first button write or profile switch, the settings block and all button tables are saved to
  `mouse-backup/<id>-profil<n>-<time>.json` in the app config folder.
- Buttons are read back; when they differ, the old table is written again.
- Only the active profile's table is written. The Hub also sends the settings (0F, 22, 23) after it; on the Spirit the
  button write alone is enough, on these mice that is not tried.

## Not done

- Debounce: the Hub offers it (block byte 47), but its list of values is not in the files we have. Shown, not changed.
- Per-stage colours: the Hub marks them as kept by the app (`host`), not as a setting of the mouse.
