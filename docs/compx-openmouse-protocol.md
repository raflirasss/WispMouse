# Compx flash protocol: brands ported from OpenMouse

Driver: `app/src-tauri/src/driver/compx_om.rs`. Lamzu, Scyrox, Zaopin, GravaStar, Pulsar, Teevolution, VGN. Not verified on hardware.

## Frames
Report id 8, 16-byte body `[cmd, error, addrHi, addrLo, len, payload(10), ck]`, `ck = 0x55 - (8 + sum(body[0..15]))`.

Sent: 0x01 handshake (reply CID / MID), 0x03 online and host control, 0x04 battery, 0x12 firmware, 0x08 flash read, 0x07 flash write (listed fields only; each sealed so its bytes sum to 0x55). Never 0x09 (factory reset), pairing, firmware update. Polling codes written: 8, 4, 2, 1, 0x10, 0x20 (nothing above 4000 Hz).

## Telling shared ids apart
- Scyrox F515/F517 are also used by the Vortex Ignix Xtreme: Scyrox requires CID 0x3E.
- Teevolution F520/F523 are also used by Fantech (MID 1): that model is excluded here. Fantech's basic family entry claims CID 14 with any MID, so Teevolution must be registered before Fantech.
- Zaopin requires CID 7 with a known MID; GravaStar CID 18; Lamzu F50x CID 0x0B or no handshake.

## Limits
DPI stages: Scyrox 5, Teevolution 4, others 8. An unlisted 3710 mouse needs a mouse collection, and its DPI is read-only. A Fantech-named mouse on F520 / F523 is left to fantech.rs.

## Not supported
Buttons, macros, lighting, profiles, receiver LEDs, 8000 Hz (no mouse of these was seen running at it), Scyrox 20K / angle tuning, Teevolution sensor mode and LCD clock. Scyrox V8S handshake CID is taken from the source's model table, not from a capture.

## Sources
OpenMouse mouse-protocol @f9aa90b (AGPL-3.0): `src/lamzu/atlantis.ts`, `src/drivers/lamzu-atlantis/hid.ts`, and the `scyrox`, `zaopin`, `gravastar`, `pulsar`, `teevolution`, `vgn` modules and drivers.
