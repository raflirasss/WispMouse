# Rapoo VT9 Pro (driver/rapoo_vt9.rs)

VID 0x24AE, receiver 0x1205, cable 0x4405. Read only. `verified: false`.

Source: OpenMouse mouse-protocol (AGPL-3.0) @f9aa90b: `src/rapoo/index.ts`, `src/drivers/rapoo/hid.ts`.

Usage page 0xFF00 usage 0x0E. Output report 0xBA, 31 bytes `A5, cmd, len, addr u32 LE`; the answer is read with
GET_REPORT(Input) 0xBA (`hid::Device::get_input`). Blocks: 0x880 polling, 0x888 DPI, 0x898 active stage, 0x8C0 debounce.
Battery: command `AA`. Shown: DPI stages, active stage, polling, debounce, battery. Upstream writes nothing, so neither
does this driver.
