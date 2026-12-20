# Press Play mice from the official Hub (beta drivers)

Source: the official Press Play Hub (hub.pressplayid.com), a WebHID configurator. Its driver bundle was saved as text
and read statically, never executed. Each Hub driver was extracted into a spec by one agent and re-checked against
the code by a second, adversarial one. Each Wispmouse driver was then written from its spec and reviewed
adversarially against the Hub code once more. No Press Play code is copied into Wispmouse. All of these drivers are
`verified: false` (beta) until someone tests them on a real mouse.

| Mouse | Driver | VID:PID (wired / dongle) | Transport |
|---|---|---|---|
| SPIRIT Pro 3395 Tanjiro, IRIS, AERO | `compx.rs` | 3554:F57D/F5D5, F59A/F53C, FB36/FB35 | output report 8, 17 bytes, see `spiritpro-protocol.md` |
| NOVA Ergo v2, ATLAS Lite | `yjx.rs` | A8A4/A8A5:2255 (same as the Spirit) | Spirit-style 64-byte `55` frames on usage page FF01, see `nova-atlas-protocol.md` |
| ATLAS 3315 | `atlas3315.rs` | 1D57:2410/FA60 | feature reports, staged reads (A0), 16-bit sums; buttons and macros below |
| ICARUS V2 NearLink | `icarus.rs` | 7768:6D34/6434 | report 6 (64 bytes) + 7, usage page FFB2 |
| SPIRIT Pro 3950, 3950 Smokey Black | `spiritpro8k.rs` | 3151:4026/402D, 503A/503D | feature reports, 64 bytes, byte-7 checksum, dongle FETCH flow |
| IRIS v2 NearLink | `irisv2.rs` | 363C:EC05/EC06 | report 11, 63-byte `[op, len, payload]`, see `irisv2-protocol.md` |

## Shared rules in every driver

- `allowed()` whitelist in the send path. It lets through only the frames the Hub itself sends in its normal read and
  settings flow, with exact bytes. Unit tests compare frames with bytes recomputed from the Hub code.
- Never sent: firmware/DFU, pairing, factory reset, VID/PID/serial/CID writes, long-range/radio mode
  and 8000 Hz polling. Buttons, macros and lighting are written only by the drivers that have a `*_keys.rs`. 2000/4000 Hz only where the Hub offers them for that mouse.
- Read-modify-write: bytes the driver does not understand go back exactly as read. A value the mouse never reports
  is not written from a guess.
- Mice that share one VID/PID (Spirit / NOVA Ergo v2 / ATLAS Lite) are told apart by their HID product name, with
  the Hub's rules (`spirit::yjx_family`).

## Fixes after the bug-check audit (2026-12-15)

- SPIRIT Pro 3950 (`spiritpro8k.rs`): the Hub has no battery read over the cable, so there the last known percent
  stays and charging = cable. A stored DPI that is not a 50..30000 step and a stage outside the count are `KEEP` (0)
  instead of a rounded / clamped stand-in. A failed write or read-back marks State stale (re-read before the next
  apply).
- IRIS v2 (`irisv2.rs`): charging = the Hub's flag or the cable (so "full" / "unplug" fire at 100 % on the cable);
  0 % is no reading. An unknown polling code is `KEEP`. WR_DPI and WR_CFG both pass the whitelist before either is
  sent; a failed send or read-back marks State stale.
- Both, and `compx.rs`: an id plugged in without its config collection sets `State.error` instead of a silent absence.

## Known limits

- Settings holds 8 DPI stages. ICARUS V2 shows all 7 of its stages.
- ICARUS V2: the mouse never reports its stage DPI values. Wispmouse only sends a stage whose value you set in this
  session.
- ICARUS V2: the mouse cannot report its macros either (next section).
- ATLAS 3315: battery comes only from the mouse's own power events (the Hub has no battery request).
- Not in the Hub at all, so not supported: Firefly, Airkeys M1/M2, ICARUS V2 Mini (it may share the ICARUS V2 IDs),
  NOVA v1 and older mice.

## ICARUS V2 buttons and macros (`icarus_keys.rs`)

All frames are report 6: `06 op lenLo lenHi 00 payload`. Not tested on a real mouse yet.

**Buttons.** Read with 0x10, then 0x11, whose table wins when it is complete. Written whole with 0x12. The table is
eight 4-byte records: left, right, middle, Forward, Back, scroll up, scroll down, DPI. Forward comes before Back, the
other way round from Wispmouse. Left is locked and the Hub hides the last three, so those go back as read.

| Record | Action |
|---|---|
| `10 mask 00 00` | 01 left, 02 right, 04 middle, 08 Back, 10 Forward, 20 scroll up, 40 scroll down |
| `10 00 00 FE` / `10 00 00 02` | scroll left / right |
| `1F 01 00 00` | next DPI stage |
| `30 lo hi 00` | media key (consumer usage) |
| `60 n 01 00` | macro n, played once |
| `00 00 00 00` | off |

The Hub has no keyboard keys for this mouse, and no repeat modes for macros.

**Macros.** Two 0x31 packets, 60 ms after each, no reply and no read command:

- `06 31 3B 00 00 40 00`, then `60 00`, `70 00`, `80 00` for each macro on a button
- `06 31 len 3B 00`, then the pool: five zero bytes and the macros, with four zero bytes between them. The pool is at
  most 59 bytes
- one macro: `0A 00`, then `42 key 5E 00 02 key gapLo gapHi` per key press (`4E` for the last one), then `83 01`. The
  gap is the down and up delay together, at least 10 ms, and always 10 ms for the last press

So the pool holds 6 presses in one macro, 5 in two or 4 in three, for the whole mouse. Keys are pressed one at a time,
so a combination such as Ctrl+C is refused (the Hub would type Ctrl, then C).

The pool has no slot numbers and the Hub leaves empty slots out of it, so with a gap its code does not say which macro
a button plays. Wispmouse puts only the macros on buttons in the pool, numbered 0, 1, 2 in pool order. What it wrote
is kept in `icarus-v2-macro.json` in the config folder. A macro button that does not match that file was made
elsewhere: it shows as "Kustom", and a write that would erase its macro is refused. A macro replaced by another app
under the same button and number cannot be noticed; saving the macros again writes them back.

**Order of a write.** Read the table and stop if it differs from what the window shows, back the table up in
`mouse-backup`, write it, read it back, then send the macros. If a step fails, the old table is written back.

## ATLAS 3315 buttons, macros, colours and profiles (`atlas_keys.rs`)

Settings, colours and buttons are per onboard profile (5). The ten macro slots are shared by all profiles. Not tested on
a real mouse yet; the whole flow is tested on a simulated one (`simulated_mouse`).

**Buttons**, report 8, 59 bytes: `[08, 3B, profile, 18 x [type, a, b], sum hi, sum lo]`, sum over bytes 3..56. Wispmouse
button order = records 0, 1, 2, 3, 4, 9, 16, 17; the other ten go back as read. Left is locked.

| Type | Action | Type | Action |
|---|---|---|---|
| 1 (0) | off | 13 / 14 / 15 | DPI cycle / + / - |
| 2..6 | left, right, middle, back, forward | 17 | keyboard `[17, modifiers, usage]`, left modifiers only |
| 7 / 8 | double click / fire button | 18 | macro `[18, 0, slot 1..10]` |
| 9 / 10 | scroll up / down | 21..28 | player, previous, next, play, stop, mute, volume + / - |
| 11 / 12 | tilt left / right | 29..38 | calculator, mail, favourites, forward, back, stop, my computer, refresh, home, search |

**Macro slot**, report 9: 128 bytes sent as three reports `[09, 40|40|0C, slot, 0|1|2, data]`. Byte 0 play mode (0 once,
1 until any key, 2 while held), 4 loops (the Hub always sends 1), 25 entry count, entries from 26, sum of 0..125 at 126. An
entry is `[80 if released | ms, code]`; a delay above 127 ms keeps its last two digits there and adds `[n, 3]` = n x 100 ms.
At most 50 entries. Codes: HID usages, mouse buttons 241..245.

- The play mode is in the slot, so one slot plays only one way. Binding a button to another mode writes the slot again.
- The Hub reads three reports back but only uses the first: mode at byte 3, loops 7, count 28. Wispmouse compares that
  report (the first 17 entries); the rest of a longer macro is covered only by the mouse's own checksum.
- So a slot filled by another app cannot be put back completely. The three raw reports are kept in `mouse-backup` first.

**Stage colours**: bytes 25..48 of the DPI report. No effect, brightness or speed exists for this mouse.

**Profile switch**, report 12: `[0C, 06 cable | 0A dongle, p, ~p, 05, FA]`, then the profile is read back.

**Number of DPI stages** (`variableStages`), 1..8: the same DPI report with mask `(1 << n) - 1`, unused stages 0 and the
active stage at most n. An added stage without a value starts at the Hub's own default. Colours stay as read.

A macro already in the mouse cannot be checked past its first 17 events, so `macro_readable` is false: the app asks before
a slot is overwritten for the first time.
