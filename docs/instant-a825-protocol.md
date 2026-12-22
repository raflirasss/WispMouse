# Instant A825

Driver: `app/src-tauri/src/driver/instant.rs`. Sades Kaze, EvoFox Phantom Air and other A825 rebrands (30FA:1440 / 1E01 / 7F7F, collection 0xFF01:0x01, 8-byte feature report 7). Not verified on hardware by us.

Block access: `07 18 sub index addrLo addrHi data length-1`; sub 03 write, 09 finish, 00 commit, 05 read (value = byte 1 of the reply), 10 enter save mode. Read-only in Wispmouse: the only proven write goes to the stored configuration. Bytes read: 0x13 and 0x15..0x17 DPI codes, 0x18 active stage, 0x19 stage mask, 0x1E polling (07=125, 03=250, 01=500, 00=1000).

The mouse is accepted only when the stored image starts with 0x5A.

## Not supported
Buttons, key codes, lighting, the live DPI command 0x12 (effect never observed).

## Sources
OpenMouse mouse-protocol @f9aa90b (AGPL-3.0): `src/instant/protocol.ts`, `src/drivers/instant/a825-hid.ts`, `docs/instant-a825.md`.
