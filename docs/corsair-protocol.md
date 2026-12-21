# Corsair (driver `driver/corsair.rs`)

Two driver instances in one file: `corsair-legacy` (NXP protocol) and `corsair-bragi`. Not tried on a mouse: no Corsair
device was plugged in while writing it (`verified: false`).

## Sources

Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253:
- `src/corsair/index.ts`, `src/drivers/corsair/hid.ts` (legacy)
- `src/corsair/bragi.ts`, `src/drivers/corsair/bragi-hid.ts` (Bragi)
- captures `corsair-nightsword`, `corsair-ironclaw-rgb`, `corsair-ironclaw-rgb-wireless`, `corsair-scimitar-rgb-elite`,
  `corsair-scimitar-elite-wireless-se` (README, PROTOCOL.md, `.hex`/`.txt`).

Licence note: the file header of `corsair.rs` carries the attribution line; keep it.

## Legacy (NIGHTSWORD RGB 0x1B5C, IRONCLAW RGB wired 0x1B5D)

- Interface: usage page 0xFFC2, usage 4 (MI_01). MI_00 has another 0xFFC2 collection (usage 3) that never answers: not used.
- 64-byte FEATURE reports, report id 0. GET = set feature, wait 20 ms, get feature; the reply echoes bytes 0..3.
  A SET has no reply: confirmed by a GET.
- `0E 01 00` identify: firmware u16 LE @8 (`41 03` = 3.41), bootloader @10, VID @12, PID @14 (LE), poll ms @16.
- `0E 13 <sub> 00`: sub 2 current slot (+ X/Y u16 BE @5/@7), 3 lift-off, 4 angle snap, 5 enabled-slot mask,
  `D0|n` slot n: X BE @5, Y BE @7, RGB @9..11.
- SET (byte 3 = 0, live profile, gone after a power cycle): `07 13 02 00 n` select slot, `05` mask, `D0|n` slot DPI
  `[xy flag, x lo, x hi, y lo, y hi, r, g, b]` (little-endian, colour mandatory or it is cleared), `03` lift 1..5,
  `04` snap 0/1.
- Slot d0 is iCUE's Sniper slot: never written. Numbered stages are d1..; NIGHTSWORD d1..d5, IRONCLAW d1..d3
  (d4/d5 accept a mask bit but never keep a DPI). A write to a slot that is not enabled in the mask is ignored: the mask is
  written first.
- Wispmouse: stages = enabled numbered slots; count change writes the mask (bits above the model's limit and the Sniper bit
  kept), DPI per slot with its colour read first, Y kept when it differs from X, lift-off 1/3/5 (Rendah/Sedang/Tinggi),
  angle snapping. Every change is read back; on a mismatch the old stage table, mask, active slot, lift-off and snap are
  written back.
- Basic caps for an unknown model (found by family): DPI of up to 3 stages, no extras.

## Bragi

- Interface: usage page 0xFF42, the collection with an output report (the receiver's other 0xFF42 collection is input only).
  Output/input reports without id: 64 bytes (IRONCLAW, SE), 128 bytes (SCIMITAR RGB ELITE); the driver sends the short
  request and `hid::write_report` pads it to the collection's size.
- Request `[0x08|slot, cmd, prop, 0, value LE]`, reply `[slot, cmd, status, value LE]` (status 0 ok, 1 invalid value,
  3 failed / refused, 5 unsupported). Slot 0 = device on the cable; a receiver relays slot 1..7 (property 0x36 bit n).
- GET properties used: 0x01 polling (not shown), 0x02 brightness (tenths of a percent), 0x03 mode (1 hardware,
  2 software), 0x06 lift-off, 0x07 angle snap, 0x0F battery (tenths), 0x10 battery state (1 charging), 0x11/0x12 vendor/product id,
  0x13 firmware (`major.minor.build LE`), 0x21/0x22 live DPI X/Y, 0x36 slots.
- SETs sent (OpenMouse hardware checks), SCIMITAR RGB ELITE (cable, hardware mode): 0x21/0x22 live DPI 100..18000 (lost on replug),
  0x06 lift-off 2/3/4, 0x07 snap, 0x02 brightness 0/33/66/100 %. IRONCLAW RGB WIRELESS (cable): hardware mode refuses SETs;
  brightness only, as `mode 2`, brightness, `mode 1` (mode 1 retried and read back). Through a receiver: read only.
- SCIMITAR ELITE WIRELESS SE and unknown models: read only (firmware, battery). OpenMouse itself has no verified write there.
  An unknown model (family) is accepted only if it answers the live DPI read; keyboards do not.

## Ids

| Driver | USB ids (VID 0x1B1C) |
|---|---|
| corsair-legacy | 1B5C NIGHTSWORD RGB, 1B5D IRONCLAW RGB |
| corsair-bragi | 1B4C IRONCLAW RGB WIRELESS, 1BE3 SCIMITAR RGB ELITE, 2B22 SCIMITAR ELITE WIRELESS SE; receivers 1B66, 1BDC, 2B00 |

`family()`: legacy `(0x1B1C, 0xFFC2)`, Bragi `(0x1B1C, 0xFF42)`. An unlisted id is tried only if it has a mouse collection
(usage page 1, usage 2; keyboards have none) and answers the read-only identify.

## Left out

- Polling-rate writes (property 0x01 / legacy `07 0A`): the mouse re-enumerates; not proven safe for a hot reconnect.
- Bragi onboard profile resources (handles `0x0D/0x09/0x08/0x06/0x07/0x05`): DPI stage values (settings table `0xD43D` + header
  revision), lighting layers, direct RGB frame, `0x0049` strip. OpenMouse verified them on the IRONCLAW wired and SCIMITAR RGB
  ELITE but they write the mouse's permanent memory in a multi-step sequence: not ported yet. Consequence: Bragi DPI is the live value
  (single stage, SCIMITAR only); no stage list.
- Bragi `SET 0x4F` stage select, lighting colours/effects, legacy stage colours (`Lighting`): colours are preserved, not editable.
- Button remaps, macros, legacy profile id/name (`0x15`/`0x16`), hardware profile (flag 1): no proven write.
- Surface calibration, firmware, DFU: never.
- Bluetooth mode, SE through a receiver writes: no evidence.
- `iCUE.exe` as the official process name is assumed (OpenMouse only says "iCUE"); OpenMouse reports reads and writes coexisting
  with iCUE, but its service re-applies its profile, so the driver stays off the mouse while iCUE runs.
- One OpenMouse note: do not write to the keyboard interface (interface 3) of the SE; only the vendor collection is opened.
