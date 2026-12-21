# Xiaomi Mi Gaming Mouse (driver/xiaomi.rs)

VID 0x2717; PID 0x5009 (wired) and 0x500B (wireless receiver). Port of OpenMouse, not tested on a real mouse: `verified: false`
(OpenMouse itself marks only 0x5009 as tested, by the author of the third-party Qt app it came from).

## Sources
OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: `src/xiaomi/index.ts`, `src/drivers/xiaomi/hid.ts`. No capture folder for this brand.

## Protocol
- Collection: vendor page 0xFF00 usage 2, numbered report 0x4D, 32 bytes. Request `4D cmd ...`; the answer echoes bytes 0..1.
- Identify (read-only): `4D C2`; reply must echo `4D C2` with five level bytes <= 144 and an active byte <= 8, else the device is released.
- Reads: `90` battery (byte 3 percent), `C2` DPI (bytes 3..7 = DPI/50, byte 8 active), `C4` polling (byte 3 = `1<<i` for 1000/500/250/125).
- Writes (unanswered, so each is read back and rolled back): `C1 l1..l5 active 00 05`, `C3 bit`.

## Sent / never sent
Sent: `90`, `C2`, `C4`, `C1`, `C3` only (whitelist `allowed()`, values checked). Never: lighting `A1`, binding `B1`, the macro channel
report 0x57, anything else.

## Caps
DPI 50..7200 step 50, five stages (editable), rates 125/250/500/1000, battery on the wireless id only. Basic variant for unlisted
ids that pass the identify (same features). `family` = `[(0x2717, 0xFF00)]`.

## Left out
Buttons, lighting (two zones), macros: bindings are 16-bit combos and the app's eight slots are not mapped yet.
No stored-settings command exists in the protocol, so `save_permanent` is off.
