# Endgame Gear protocols (driver/endgame_op1.rs, endgame_ot.rs, endgame_we.rs)

Endgame Gear (VID **0x3367**) ships three unrelated configuration protocols. Wispmouse has one driver file per
protocol. All three are ports of the OpenMouse project, not of the official tools, and none was tested on a real
mouse: every caps is `verified: false`.

## Sources

OpenMouse mouse-protocol (AGPL-3.0), https://github.com/OpenMouse-Project/mouse-protocol, commit **7f0c253**,
read from a local clone (read only):

| Wispmouse file | OpenMouse files ported |
|---|---|
| `endgame_op1.rs` | `src/endgame-gear/op1.ts`, `src/drivers/endgame/egg-op1-hid.ts` (frames checked against `egg-op1-hid.test.ts`, `egg-op1-protocol.test.ts`) |
| `endgame_ot.rs` | `src/endgame-gear/ot.ts`, `src/drivers/endgame/egg-ot-hid.ts` (`egg-ot-protocol.test.ts`) |
| `endgame_we.rs` | `src/endgame-gear/wireless.ts`, `src/drivers/endgame/egg-we-hid.ts`, `src/drivers/endgame/egg-we-control.ts` (`egg-we-protocol.test.ts`) |

Also read: `docs/endgame-gear-devices.md`, `docs/endgame-gear-ot.md`. OpenMouse's own sources: the vendor tools
(OP1 8K / EL1 / OP1w configuration tools, "Endgame Gear Configuration Software" 1.6.400, XM1r 1.2.2, WE Series
software) and johanneszab/endgame-op1w `re/PROTOCOL.md` (USB captures of the OP1w 4K tool). Each Rust file starts
with the attribution line. Captures: OpenMouse has no `captures/` folder for any Endgame Gear mouse; the only
hardware-derived data is the OP1w 4K v2 config blob and the vendor's 1000 -> 2000 Hz block write ("capture 07")
quoted in `egg-op1-hid.test.ts`. Both are reproduced byte for byte in `endgame_op1.rs` tests
(`block_writes_match_vendor_capture`): match.

## How the three are told apart on VID 0x3367

| protocol | collection | what the driver checks before it writes |
|---|---|---|
| OP1 (K26/W26) | any collection with a feature report of **64 bytes or more** (0xA0 config 1041 B, 0xA1 command 64 B) | PID in its group (dongle: mouse-info names a PID of the group's generation), config read back with status 0x01, 1..4 stages, a valid CPI |
| OT | usage page **0xFFA1 / usage 0x00A5**, feature report 0 (64 B) | PID 0x1903/0x1905/0x1906, the six profile blocks reassemble into a plausible effect |
| WE | the **17-byte FF02 (feature 8) + FF01 (input 9)** pair, and **no** 64-byte-or-larger feature report on any collection of that id | the profile header (rate / stage count / active stage) reads with valid `[v, 0x55 - v]` pairs |

PIDs 0x1970, 0x1972, 0x1968, 0x1982 are listed by both the OP1 4K groups and the WE driver (OpenMouse's issue #107:
the OP1w 4K v2 dongle reuses the OP1we dongle's 0x1970). The collection rule above (OpenMouse's
`hasOp1EightKCommandReport`) keeps them apart: WE never opens an id that has an OP1 report.

`family()`: only the WE driver, `(0x3367, 0xFF02)` with the read-only header read as identify. OP1: OpenMouse does
not know its usage page, so no family. OT: the vendor session starts with kComSetPasswd before any read, which is
not a pure read, and the only unlisted OT PID (0x1910) has no known model: no family.

## OP1 / K26 / W26 (endgame_op1.rs)

Frames (Windows buffer, report id in byte 0, so index = OpenMouse `EGG_OFFSET`):

- read: SET 0xA1 `[0x12, 0...]` (load), wait 80 ms, GET 0xA1 or 0xA0 (6 tries, backoff 60..400 ms, 3 rounds).
  Valid = length >= 131, byte 1 = 0x01, byte 30 in 1..4, byte 21 != 0, stage 1 CPI valid for the model.
- wired store: SET 0xA0 = the config from byte 1 with byte 1 = **0x11**, wait 300 ms, poll GET 0xA1 for 0x01
  (0x03 = busy; 8 tries).
- 4K block writes (both generations refuse the store with 0x07): SET 0xA1 `[op, 0x0F, len, 0, 0, chunk]`, payload
  at byte 16; 0x14 sensor (28 B: blob 07 08 09 0A 0B 01 0E 0D + blob 0x23..0x37), 0x15 power (10 B: blob 0C 05 06 04,
  the five button filters 0x3D + 7b, 03; + glass byte 0x6F on models with glass mode), 0x16 buttons (two 28-byte
  chunks of blob 0x37..0x6F). Only changed blocks are sent; blob offset = buffer index - 16.
- 0x1970 dongle: SET 0xA1 `[0x0E]`, wait 150 ms, GET 0xA1: status 0x01 and VID 0x3367 at byte 16 -> paired PID at 18.
- firmware: SET 0xA1 `[0x02]`, GET 0xA1, BCD at 17/18 (`eggFormatFirmwareVersion`).

| field | offset | values written |
|---|---|---|
| polling divider | 21 | 8000 / Hz for the group's rates; 4K: 0x80 reads as 1000 Hz |
| slam-click filter | 22 bit 0 | 0 / 1 (other bits kept) |
| LOD | 25 | v1 0/1/2 = 0.7/1/2 mm; v2 0..10 = 0.7..1.7 mm; EL1 register bytes C2 C7 CE D2 D9; 4K v1 1/2 mm |
| angle snapping | 26 | 0 / 1 |
| ripple | 27 | 0 / 1; EL1: bits 0..1 only (smoothing tuning 01 = ripple on, 00 = off; downshift bits kept) |
| motion sync | 28 | 0 / 1 |
| stage count | 30 | 1..4 |
| stages | 51 + 5i | `[0, x, x]` (split flag 0, X = Y); an untouched split X/Y stage is kept |

The whitelist (`diff_ok`) compares the new config with the one just read: any other changed byte, a glass-mode
change, or a value outside the lists refuses the write. Every write is read back; a difference writes the old
config back the same way and reports an error.

### Driver ids, models, USB ids

| caps id | models | PIDs | DPI | polling |
|---|---|---|---|---|
| egg-8k | OP1 8K, XM2 8K (26000), OP1 8K Purple Frost (30000) | 1964 1966 1976 | 50.. /50 | 125..8000 |
| egg-8k-v2 | OP1 8K v2 (+ RIN, same PID), XM2 8K v2 | 1978 1980 | 10..10000 /10, 10050..30000 /50 | 125..8000 |
| egg-el1 | EL1 | 1988 | 1..40000 /1 | 125..8000 |
| egg-4k | OP1w 4K, XM2w 4K | 1972 1968 + dongle 1970 | 50..26000 /50 | 1000, 2000, 4000 |
| egg-4k-v2 | OP1w 4K v2, XM2w 4K v2 | 1984 1982 + dongle 1970 | as v2 | 125, 1000, 2000, 4000 |

Model limits come in `Firmware.max_dpi`. 4 stages, stage count editable. The config holds no active stage, so
`active_stage` is shown as 1 and never written. No battery (OpenMouse reads none). Glass mode is read: while on,
LOD is hidden and LOD / polling changes are refused (the firmware owns them).

## OT (endgame_ot.rs)

64-byte feature report 0 on 0xFFA1/0x00A5: `[0, comtype, packetId 0, payload...]`. Query = first reply whose byte 1
is not 0 and not ACK (20); set = ACK or Response (21); 10 writes x 10 reads. Session: kComSetPasswd (19, the app's
static 32-character password) then kComQueryFirmwareVersion (17). Profile 0 = 118-byte effect, read by
kComQueryProfileData (51) blocks 0, 1, 2, 3, 4, 6 (`[0, 51, 0, block, profile 0]`), written whole by six
kComSetProfileData (52) packets in the vendor order 1, 2, 3, 4, 6, 0 (each `[block, effect[1..4], slice]`, main =
effect[0..50] with byte 0 = block id).

| field | offset | values written |
|---|---|---|
| CPI X / Y | 4 + 2i / 103 + 2i (u16 LE) | X = Y, 50..10000 /50, 10100..max /100 |
| active stage | 16 | read only |
| poll-rate index | 17 | 0 = 1000, 1 = 500, 2 = 250, 3 = 125 Hz (vendor struct comment, not seen on the wire) |
| lift-off | 23 | 1 = 1 mm, 2 = 2 mm |
| profile flags | 12 (u32) | bit 3 angle snap, 5 motion sync smooth, 6 ripple, 14 motion sync responsive, 15 slam-click |

caps id **egg-ot**: XM1r (0x1903, max 19000), OP1 (0x1906), OP1 RGB (0x1905), max 26000; 4 fixed stages; polling
125..1000; extras lod, motion_sync (responsive), motion_sync_smooth, angle_snap, ripple, slamclick. `diff_ok` allows
only those bytes / bits; the read-back compares the whole effect (byte 0 excepted, which the main packet overwrites).

## WE (endgame_we.rs)

The OEM "OemDrv" family: feature report 8 (17 B) on FF02, answers on input report 9 (17 B) on FF01; frame
`08 cmd 00 aH aL len data ck` with the whole report summing to 0x55 (identical to `compx_brands::req_*`). ReadEEPROM
(08) in 8-byte pieces over 0x00..0xB5 (35 ms apart through the receiver), WriteEEPROM (07) ack = status 0,
GetPower (04): percent at payload 5, charging at 6.

| field | address | values written |
|---|---|---|
| report rate | 0x00 pair | divider 8/4/2/1 = 125/250/500/1000 Hz |
| stage count | 0x02 pair | read only |
| active stage | 0x04 pair | read only (OpenMouse once mis-mapped polling here) |
| LOD | 0x0A pair | 1 = 1 mm, 2 = 2 mm |
| DPI stages | 0x0C + 4i `[x, y, flags, ck]` | X = Y = cpi / 50 - 1 (50..12800), flags kept |

caps id **egg-we**: OP1we (cable 0x1962, 0x1972; receiver 0x1961, 0x1970), XM2we (receivers 0x1960, 0x1968, 0x1982).
Unknown model through `family`: `CAPS_BASIC` (same id, no model list, same DPI / polling / LOD, nothing else).

## Left out, and why

- **8000 Hz together with motion sync** on 1964 / 1966: these cannot run both (OpenMouse `motionSyncAt8k` false), so the
  write is refused with a message and nothing is switched off on its own.
- **Factory reset** (OP1 0x13), **firmware** flash / reset (OT 8, 9, 18; OP1 has no flash in OpenMouse), OT flash /
  clear / save / reset-mouse commands, **pairing**: forbidden.
- **Buttons** on OP1 and OT: OpenMouse has the OP1 codec (mouse, scroll, keyboard, CPI, media, disabled; with a
  left-handed swap of the primary button) and only a decoder for OT. Not mapped to Wispmouse `Button` codes in this
  pass; the OT button write does not exist in OpenMouse at all.
- **Glass mode**, **sensor angle tuning** (-127..127, wider than Wispmouse's `angle_tune` slider), **force max FPS**,
  **LED lift-off**, **motion-jitter filter**, **SPDT / GX modes**, **multiclick filters**, **EL1 CPI downshift**:
  proven in OpenMouse but no matching Wispmouse control; left for later.
- **Active stage** on OP1 (not stored) and WE / OT (proven address, but OpenMouse never writes it).
- **WE debounce (0xA9) and sleep (0xAD)**: addresses known, OpenMouse leaves them vendor-only (units unproven).
- **OT RGB effect** (OP1 RGB), LED stage colours, OT profile activation and macros: no proven writer.
- **Battery** on OP1w / XM2w 4K: OpenMouse has no battery command for them. OT 0x1910 wireless telemetry: no model.
- **XM1 / XM1 RGB**: InstallShield installers OpenMouse could not unpack, PIDs unknown.
- **Official app process names**: unknown, so `official_exe: None` (the window still says "Endgame Gear").

## Not tested on hardware

No 0x3367 device was plugged in on this PC. First real test per protocol: connect read only, then one write each
(record old value, read back, restore).
