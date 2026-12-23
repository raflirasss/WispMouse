# Compx XVI protocol (Pwnage, Lamzu 0x373E / 0x37B0)

Driver: `app/src-tauri/src/driver/xvi.rs`. Not verified on hardware.

64-byte feature report, id 0: `[status, 0, target, length, page, command, args...]`. Target 0 dongle, 2 mouse (CRDRAKO cable uses 0). Status 0x00 request, 0xA0 pending, 0xA1 ok, 0xA2 unsupported, 0xA3 busy. A receiver may return the request itself first: keep reading (upstream fix 3239548). Get commands are the set command | 0x80.

Device page 0: firmware 0x81 (Pwnage 0x01), battery 0x83, active profile 0x85, sleep 0x07 (seconds, big endian), debounce 0x08.
Profile page 1 (first argument = profile): polling 0x00, DPI stages 0x01 (`count, x be16, y be16 ...`), active stage 0x02, angle snap 0x04, lift-off 0x08, motion sync 0x09, ripple 0x0A.

Polling codes: 08=125, 04=250, 02=500, 01/10=1000, 20=2000, 40=4000. 0x80 = 8000, only on the Vancer (0067, 000A) and Unius (003D) receivers.

The HID usage pages of the Pwnage and Vancer / Attack Shark config collections are not stated by the source; vendor pages with a 65-byte feature report are tried.

## Unlisted Lamzu (37B0)
Needs a mouse collection; DPI is read-only. A mouse reporting more stages than its model has is not opened.

## Not supported
Stage count, profile switching, buttons, magnetic switches, lighting, receiver LEDs, pairing, LunaFury's own onboard commands, competitive / hyper modes.

## Sources
OpenMouse mouse-protocol @f9aa90b (AGPL-3.0): `src/pwnage/index.ts`, `src/drivers/pwnage/hid.ts`, `src/lamzu/index.ts`, `src/compx/codec.ts`, `src/drivers/lamzu/hid.ts`, `docs/lamzu-inca-testing.md`.
