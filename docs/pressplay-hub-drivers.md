# Press Play mice from the official Hub (beta drivers)

Source: the official Press Play Hub (hub.pressplayid.com), a WebHID configurator. Its driver bundle was saved as text
and read statically, never executed. Each Hub driver was extracted into a spec by one agent and re-checked against
the code by a second, adversarial one. Each Wispmouse driver was then written from its spec and reviewed
adversarially against the Hub code once more. No Press Play code is copied into Wispmouse. All of these drivers are
`verified: false` (beta) until someone tests them on a real mouse.

| Mouse | Driver | VID:PID (wired / dongle) | Transport |
|---|---|---|---|
| SPIRIT Pro 3395 Tanjiro, IRIS, AERO | `compx.rs` | 3554:F57D/F5D5, F59A/F53C, FB36/FB35 | output report 8, 17 bytes, see `spiritpro-protocol.md` |
| NOVA Ergo v2, ATLAS Lite | `yjx.rs` | A8A4/A8A5:2255 (same as the Spirit) | Spirit-style 64-byte `55` frames on usage page FF01 |
| ATLAS 3315 | `atlas3315.rs` | 1D57:2410/FA60 | feature reports, staged reads (A0), 16-bit sums |
| ICARUS V2 NearLink | `icarus.rs` | 7768:6D34/6434 | report 6 (64 bytes) + 7, usage page FFB2 |
| SPIRIT Pro 3950, 3950 Smokey Black | `spiritpro8k.rs` | 3151:4026/402D, 503A/503D | feature reports, 64 bytes, byte-7 checksum, dongle FETCH flow |
| IRIS v2 NearLink | `irisv2.rs` | 363C:EC05/EC06 | report 11, 63-byte `[op, len, payload]` |

## Shared rules in every driver

- `allowed()` whitelist in the send path. It lets through only the frames the Hub itself sends in its normal read and
  settings flow, with exact bytes. Unit tests compare frames with bytes recomputed from the Hub code.
- Never sent: firmware/DFU, pairing, factory reset, VID/PID/serial/CID writes, long-range/radio mode, button, macro
  or keymap writes, and 8000 Hz polling. 2000/4000 Hz only where the Hub offers them for that mouse.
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

- Settings holds 6 DPI stages. Mice with 7–8 stages show the first 6; the others are kept as they are.
- ICARUS V2: the mouse never reports its stage DPI values. Wispmouse only sends a stage whose value you set in this
  session.
- ATLAS 3315: battery comes only from the mouse's own power events (the Hub has no battery request).
- Not in the Hub at all, so not supported: Firefly, Airkeys M1/M2, ICARUS V2 Mini (it may share the ICARUS V2 IDs),
  NOVA v1 and older mice.
