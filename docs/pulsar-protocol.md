# Pulsar XS-1 and Pro

Driver: `app/src-tauri/src/driver/pulsar.rs` (Pulsar's Compx mice are in compx_om.rs). Not verified on hardware.

## XS-1 (3710:3404 / 3409 / 3410 / 5402 / 5403 / 5406, usage 0xFFFF:0x01)
64-byte feature report without id, `[00, command...]`, bytes 62..63 = 16-bit sum of bytes 0..61. Running DPI `05 82 05` / `05 02 05 00 00 01 x x y y`, debounce `04 83 03`, battery `08 81 01`, firmware `01 87 04`, motion sync / ripple / angle snap / lift-off under `07`. Polling is not written (the source does not either).

## Pro (3710:5405 adapter, 3710:7401 wired)
64-byte input/output report without id, `[command, parameters]`; reply starts with the command, 0xA6 refused, 0xA7 busy. B1 DPI, B2 polling (Hz, le16), B3 lift-off, B4 battery, B5 motion sync, B6 ripple, B7 angle snap, BF firmware, C2 sleep (ms, le32), C5 debounce. The adapter (5405) is read-only: OpenMouse sends C3 (save-allow) after every set there and only the wired model is noted to take effect without it, so Wispmouse writes nothing over the adapter and never sends C3. The usage page of the wired model's collection is not stated by the source.

## Not ported
The "Areson" variant (25A7:FA7B/FA7C: Lamzu Atlantis OG, ARDOR Ulta, Fallen Pantera Pro): those ids are already claimed by the Inno, Rexus and JM03 drivers and need a CID/MID split there. 8000 Hz, LEDs, angle tuning, profiles.

## Sources
OpenMouse mouse-protocol @f9aa90b (AGPL-3.0): `src/pulsar/index.ts`, `src/drivers/pulsar/pulsar-xs1-hid.ts`, `pulsar-pro-hid.ts`, `pulsar-areson-hid.ts`.
