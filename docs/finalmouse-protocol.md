# Finalmouse UltralightX (driver/finalmouse.rs)

Control dongle VID 0x361D, PID 0x0100, usage page 0xFF00 / usage 1 (id `finalmouse-ulx`, `verified: false`). Starlight X
(dongles 0x0300 / 0x0301, cable 0x0310 / 0x0311) is **detected only** (`finalmouse-slx`, nothing is sent). No `family()`.

## Sources
OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: `src/finalmouse/index.ts`, `src/drivers/finalmouse/hid.ts`; frames checked
against `src/drivers/finalmouse/protocol.test.ts` (framing, DPI 1600 = `04 90 02 40 06`, polling, motion sync, decode cases,
battery curve points 3000/3880/4276/4380 mV): reproduced in the Rust tests. `docs/finalmouse-testing.md` there says the ULX
framing was verified with xBambooz/FinalmousePollingRateSwitcher; the SLX report ids (0x01/0x02) are only inferred from
xpanel's JS, which is why SLX is not driven.

## Protocol (ULX)
- OUT report 4 (report 2 for the dongle info query), 63 bytes `[2 + len, 0x80 | cmd, len, payload]`; answers on IN report 5
  (mouse) / 3 (dongle) `[inner_len, cmd, len, payload]`.
- Status burst: cmd 21 and 96 (wake all) on report 4, cmd 10 on report 2. Answers: 3 DPI, 4 polling (u16 LE), 5 battery mV,
  11 / 12 firmware, 18 motion sync, 21 LOD, 37 charging, 38 SOC + mV.
- Writes: 16 DPI (u16 LE 50..26000), 17 polling (500/1000/2000/4000), 18 motion sync (0/1), 21 LOD (1 or 2 mm).
- No acknowledgement exists: every write is verified by a new burst and, on a mismatch, each changed field is written back.

## Caps
DPI 50..26000 (single value), polling 500 / 1000 / 2000 / 4000 Hz, extras `lod` (1, 2 mm) and `motion_sync`, battery.

## Left out
8000 Hz, reboot (1, 8), pairing (40..42), FOTA/OTP, dongle LED, tournament scroll, indicator colour, all Starlight X
commands (click mode, TMR actuation, profiles, PAW LOD): unproven report ids and no read-back path.
