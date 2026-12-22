# AJAZZ NJ07 / NJ08 (driver/ajazz_nj.rs)

VID 0xA8A4 (cable) / 0xA8A5 (receiver), PID 2157 2158 2167 2168 2177 2178. `verified: false`.

Source: OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: `src/ajazz/index.ts`, `src/drivers/ajazz/hid.ts`.

The Press Play Spirit shares the vendor ids and usage page but uses PID 0x2255, so the ids do not overlap; this driver
opens only its own six PIDs and needs a valid `0E` config reply before it takes the device.

Report 0xF0, 63 bytes. `0E 01 0B 2E` reads the config, `0F 01 0A 2F` writes it (read bytes 8..53 with only polling,
active stage, stage DPI and scroll direction changed), `30 01` battery. Read back; old config restored on mismatch.

Left out: button map, lighting, sleep, 250 Hz as a choice. Blank configs are never written back. The AK820 (1A2C:9605)
is a keyboard; the AJ139 V2 MC over Bluetooth is detect-only upstream.
