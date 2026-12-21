# Microsoft IntelliMouse protocol (driver `microsoft.rs`)

Pro IntelliMouse and Classic IntelliMouse, both wired. Ported from OpenMouse; not tested on a mouse by Wispmouse
(`verified: false`).

## Ids

| caps.id | model | USB id | collection |
|---|---|---|---|
| `ms-pro-intellimouse` | Pro IntelliMouse | 045E:082A | usage page 0xFF07, usage 0x0212 |
| `ms-classic-intellimouse` | Classic IntelliMouse | 045E:0823 | usage page 0x000C (Consumer Control), usage 0x0001 |

No `family`: VID 045E is shared by every Microsoft keyboard, mouse, Xbox controller and dock, and OpenMouse knows no
identify request for this protocol. Sending even the DPI read to an unknown Microsoft device is not proven safe, so
only the two listed ids open.

## Frames

Write: feature report `0x24`, `[property, len, data...]`, zero-padded. Length with report ID: Pro 73, Classic 32.

Read: feature report `0x24` `[read property, 0x01]`, then input report `0x27`:
- Pro: `27 prop 00 len data...` (data at byte 4 with the report ID)
- Classic: `27 prop 00 len 00 data...` (data at byte 5)

| setting | read | write | data | models |
|---|---|---|---|---|
| DPI | 0x97 | 0x96 | Pro `lo hi` (200..16000 step 50); Classic `00 lo hi` (400..3200 step 200) | both |
| polling | 0x84 | 0x83 | 1 byte: 0x00 = 1000, 0x01 = 500, 0x02 = 125 Hz | Pro |
| lift-off | 0xB6 | 0xB8 | 1 byte: 0 = low, 1 = high; read 2..4 = calibrated | Pro |
| tail light | 0xB3 | 0xB2 | `r g b` | Pro |

### Reading on Windows

`ReadFile` does not work for either mouse: the OS keeps Consumer Control input reports (Classic), and the Pro's
interrupt report 0x27 is only an acknowledgement with zeroed data. Both mice answer a GET_REPORT control transfer for
input report 0x27 with the real data (OpenMouse `docs/intellimouse-limitation.md`). The driver opens its own
non-overlapped handle (read/write, or query-only when the Consumer Control collection refuses that) and uses
`HidD_SetFeature` + `HidD_GetInputReport`, polling up to 1 s (first after 50 ms, then every 10 ms) for the answer that
echoes the property. A DPI of 0 or outside the model's range is never taken as an answer (the acknowledgement shape).

OpenMouse's WebHID client falls back to made-up values (1600 DPI) when the read fails; Wispmouse never does: without
an answer nothing is shown and nothing is written.

## Caps

- One DPI value (max_stages 1, stages not editable), no debounce, no scroll direction, no battery (wired; `battery_none`).
- Pro: polling 125/500/1000, extra `lod` (Rendah/Tinggi), single tail-light colour (`stage_colors: false`, no effects,
  no brightness/speed).
- Classic: DPI only (polling fixed at 1000 Hz, read-only in OpenMouse).
- No buttons, macros, profiles, save_permanent or reset. `official_exe`: none named by OpenMouse.

## Safety

- `Model::allowed` checks every frame before it is sent: only the read requests above and the writes with values in
  range; the Classic gets only the DPI read/write. Any other property, length or non-zero padding is refused.
- Every write is read back with its read property; a mismatch writes the old value back and returns an error.
- A calibrated lift-off (2..4) is shown as "?" and is never written (it could not be put back).
- Waits after a write: Pro 250 ms, Classic 50 ms (OpenMouse).

## Left out

- Light on the Classic (OpenMouse: none), Medium lift-off (OpenMouse returns without writing), calibrated lift-off
  values, button remapping (not in OpenMouse).
- `family` (see Ids).

## Sources

- OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: `src/microsoft/index.ts`, `src/drivers/microsoft/hid.ts`,
  `src/drivers/microsoft/hid.test.ts` (byte vectors used in the unit tests), `docs/intellimouse-limitation.md`.
- No hardware capture exists in OpenMouse for these mice; OpenMouse marks neither as verified.
