# Attack Shark V2 Air

CompX report-8 flash protocol, PAW3955. Driver: `app/src-tauri/src/driver/attackshark_v2air.rs` (`attackshark-v2air`,
unverified: no hardware test by Wispmouse). Framing and check bytes as in `redragon-m933-protocol.md`.

## Identity

`3554:F515` (cable) / `3554:F517` (receiver), collection `0xFF02` / 2. Shared with the Vortex Ignix Xtreme: opened only
when cmd `0x01` answers CID `0x7C` / MID `0x13` (seen on both paths; the Ignix Xtreme's MIDs are 6-9 and 25).

## Fields

Polling `0` (to 4000 Hz offered), stage count `2` (read only), active stage `4`, lift-off `10` (codes 1-5: 0.7, 0.9,
1.2, 1.4, 1.6 mm), DPI light mode `0x4C`, brightness `0x4E`, speed `0x50`, on `0x52`, debounce `169`, motion sync
`171`, sleep `173` (also written to `183`), angle snapping `175`, ripple `177`, competitive mode `181`, sensor mode
`185` (LP / HP; receiver below 2000 Hz only), 20K FPS `225`. Receiver lights: commands `2D` (read) / `2C` (write),
three bytes 0-3 (off, link quality, battery, polling rate).

DPI: 5 records of 6 bytes at `6912`, `[xLo xHi yLo yHi flags ck]`, value = DPI - 1; from 42002 up the value is
DPI / 2 - 1 and both flag nibbles are 1. 50..60000 step 2; Wispmouse writes x = y.

## Not sent

8000 Hz, long range (`0x16`), angle tuning, pairing, reset, buttons, macros, profiles.

## Sources

OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: `docs/attackshark-v2-air.md`, `src/drivers/attackshark/compx-hid.ts`,
`src/drivers/scyrox/hid.ts`, `src/scyrox/index.ts`, `src/drivers/lamzu-atlantis/hid.ts`, `src/lamzu/atlantis.ts`.
