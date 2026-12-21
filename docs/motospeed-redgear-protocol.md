# Motospeed X6 (0BDA:FFE0 / FFF1) and Redgear X13 Pro (1B80:B412)

> Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253. The wire facts below were re-derived from that code and its docs/tests; nothing here was measured on hardware by Wispmouse unless a line says so.

## What Wispmouse does with it

`driver/motospeed.rs`: polling (never 8000 Hz), DPI stages + active stage, debounce, battery on the receiver; the general / sleep / lighting / button commands are not whitelisted. `driver/redgear.rs`: DPI index and polling index through a fresh read-modify-write of feature report 3; buttons and macros (report 4) are never touched.

## Sources (OpenMouse mouse-protocol, AGPL-3.0, commit 7f0c253)

`src/motospeed/index.ts`, `src/drivers/motospeed/hid.ts`, `src/redgear/index.ts`, `src/redgear/buttons.ts`, `src/drivers/redgear/hid.ts`.

---

## Protocol notes

## 2. Motospeed X6

Files: `src/motospeed/index.ts`, `src/motospeed/index.test.ts`, `src/drivers/motospeed/hid.ts`, `src/drivers/motospeed/hid.test.ts`. No docs, no captures beyond the test hex.

### 2.1 Device matching

VID `0x0BDA` (note: this is Realtek's VID; match PID + collection strictly).

| PID | Name | wireless | verified |
|---|---|---|---|
| `0xFFE0` | Motospeed X6 8K receiver ("Dongle 8K") | true | false |
| `0xFFF1` | Motospeed X6 (wired) | false | false |

`isSupported` (hid.ts:63-71, 487-504): VID+PID match AND some collection (recursive, any usage) with usagePage `0xFFC1` that has input report `0xB4`, output report `0xB3`, and output report `0xB5`. Usage is not checked (test fixture uses usage 1). Picker filter: `{vendorId, productId, usagePage:0xFFC1}`.

### 2.2 Transport

- Output report `0xB3` ("settings"): body 63 bytes (default). If the descriptor's 0xB3 output length is 60, the body is truncated to 60; if descriptor length is 0 (unknown) send 63; any other length → refuse (hid.ts:399-415).
- Output report `0xB5` ("command"): body 20 bytes, zero-padded.
- Input report `0xB4`: replies; settings reply has `data[0] == 0x06` (data excludes report ID). Other 0xB4 inputs (e.g. starting 0x52, battery packets) are ignored.
- No feature reports. No checksum.
- Reply matching: attach the input listener BEFORE sending; accept the first 0xB4 report whose first byte is 0x06. Timeout 2000 ms (configurable). Operations serialized.
- Writes (0xB5 commands) get no ack; driver re-reads settings to confirm.

### 2.3 First read-only request

Output report 0xB3, body `06 00 00 … 00` (63 bytes, or 60). Reply input 0xB4 beginning `06`. That is the only read.

### 2.4 Read settings

Reply layout (data = input body, report ID excluded; `motospeedDecodeSettings`, index.ts:101-168), requires length ≥ 20 and `d[0]==0x06`:

| Off | Meaning |
|---|---|
| 0 | 0x06 |
| 1 | 0x00 |
| 2 | polling index in high nibble (also repeated in low nibble); Hz = table[d[2]>>4] |
| 3 | copy of d[2] (observed) |
| 4 | active DPI stage (0-based), must be < count |
| 5..14 | 5 × u16 little-endian DPI values (stages 1..5); enabled ones must be 100..26000 |
| 15 | settings bitfield |
| 16 | DPI stage count 1..5 |
| 17 | debounce ms |
| 18 | sleep minutes |
| 19 | battery: bit7 = charging, bits0-6 = percent (only valid if wireless PID and ≤100; wired returns garbage) |

Polling table (index): `[125, 500, 1000, 2000, 4000, 8000]` (no 250 Hz).
Settings byte 15: bits0-1 LOD (1=Low, 2=High, other=unknown), 0x04 motion sync, 0x08 angle snapping, 0x10 ripple control, 0x20 UNKNOWN (driver refuses general writes if set), 0x40 invert scroll, 0x80 esports mode.

Captured wireless reply (index.test.ts:17-36): `06 00 22 22 02 90 01 20 03 B0 04 80 0C C0 12 0D 05 05 01 2E` → stages [400,800,1200,3200,4800], active 2, count 5, 1000 Hz (0x22>>4=2), LOD Low, motion sync on, angle snap on, ripple off, debounce 5, sleep 1 min, battery 46 %, not charging.

### 2.5 Write settings (all on output 0xB5, 20-byte body)

- DPI (`b5 40`): `40 FF AS FF d1L d1H d2L d2H d3L d3H d4L d4H d5L d5H CNT 00…` — AS = active stage, five u16 LE DPI values (100..26000, multiple of 100), CNT at [14] = stage count 1..5 (0 = leave unchanged). Driver always reads first and sends all five slots + count + active. Example (index.test.ts:43-55): stages [400,800,1600,3200,4800], active 2, count 5 → `40 FF 02 FF 90 01 20 03 40 06 80 0C C0 12 05`.
- Polling (`b5 41`): `41 FF IDX FF 7D 00 F4 01 E8 03 D0 07 A0 0F 40 1F 00 00 00 00` (IDX into the 6-entry table; the table of all rates as u16 LE is always included). 8000 Hz → IDX 5 (index.test.ts:59-62).
- Debounce (`b5 43`): `43 MS 00…`, MS 0..20. Example 7 → `43 07`.
- Sleep (`b5 0a`): `0A 01 MIN 00…`, MIN 1..60 (cannot disable). Example 2 → `0A 01 02`.
- General (`b5 42`): `42 LOD MS AS RC 00 SCR ESP 00…` with LOD 1=Low/2=High, MS/AS/RC 1=on/2=off, byte[5]=0, SCR 1=normal/2=inverted, ESP 1=off/2=on. Driver reads current byte 15, refuses if LOD unknown or bit 0x20 set, then sends the full tuple. Example (index.test.ts:74-83): Low, motionSync on, angle on, ripple off, normal scroll, esports off → `42 01 01 01 02 00 01 01`. hid.test.ts:275-282: settings byte 0x99 + set LOD Low → `42 01 02 01 01 00 01 02`.
- Each write is followed by a settings read; driver errors if values not retained.
Persistence: unknown (not documented).

### 2.6 Limits

DPI 100..26000 step 100 (decode accepts any integer in range), 5 stages, polling {125,500,1000,2000,4000,8000}, debounce 0..20 ms, sleep 1..60 min, LOD Low/High.

### 2.7 Battery

Byte 19 of the settings reply, only for PID 0xFFE0: `percent = b & 0x7F` (valid ≤100), `charging = b & 0x80`. Wired: null.

### 2.8 Dangerous

No firmware/reset commands in code. Report 0xB3 also carries button remap (0x52) — only send `06` on it for reads. Do not send general (0x42) when byte15 bit 0x20 is set (would clear it).

### 2.9 Not ported

Lighting `b5 24 MODE BRI SPD R G B` (write-only, mode 0 off/1 static/2 breathing/3 rainbow); button remap on 0xB3 `52 BTN 00 TYPE C2 C1 C0` (types mouse 1, multimedia 3, dpi 5, lighting 6, shortcut 8, disabled 9); macros not reversed.

### 2.10 Test vectors

1. index.test.ts:17-36 — captured settings reply decode (above).
2. index.test.ts:43-55 — DPI command bytes.
3. index.test.ts:59-70 — polling 8000 `41 FF 05 FF`, debounce `43 07`, sleep `0A 01 02`.
4. index.test.ts:74-83 — general `42 01 01 01 02 00 01 01`.
5. hid.test.ts:222-227 — settings request is `06` + zeros, 63 (or 60) bytes; 0xB5 commands 20 bytes.
6. hid.test.ts:275-282 — LOD write from byte 0x99.

### 2.11 Unproven

- Both PIDs `verified: false`. Byte 3, byte 1 meaning unknown; bit 0x20 of byte 15 unknown ("always consistently 0x20" per comment, yet the driver refuses writes when it is set — comment and code disagree on how common it is).
- 250 Hz absent from table (index 1 = 500). Polling high nibble vs low nibble: code reads high only.
- No ack; relies on re-read.

---------------------------------------------------------------------------

## 3. Redgear X13 Pro

Files: `src/redgear/index.ts`, `src/redgear/buttons.ts`, `src/drivers/redgear/hid.ts`, `hid.test.ts`, `settings.test.ts`, `buttons.test.ts`, `status-fixture.ts`, `docs/redgear-x13-pro-testing.md`.

### 3.1 Device matching

VID `0x1B80`, PID `0xB412` (only). Product string seen: "MECHREV Gaming Mouse" (Jtech). `isSupported` (hid.ts:71-77, 35-53): some collection (recursive) with usagePage `0xFF00`, usage `0x0001`, containing feature report ID 3 of exactly 39 bytes (312 bits, excluding ID). Hardware: interface 01, collection 03. Overall `verified: false`, but per-feature hardware flags true: status read, DPI, polling, static colour, standard buttons.

### 3.2 Transport

- Feature report ID 3 only for settings: GET_FEATURE(3) and SET_FEATURE(3). 40 bytes native Windows (ID + 39), 39 bytes in WebHID.
- Reply handling (`featurePayload`, hid.ts:24-33): if returned length == 40 → byte0 must be 3, strip it; if 39 → whole thing is payload. Never treat payload[0]==3 as the ID when the length is 39.
- Timeout 2000 ms per transfer. Any timeout/failure → lock out ALL further transfers until close/reopen (a timed-out transfer cannot be cancelled).
- No checksum. Serialized. "Close the vendor app before use."
- Hardware note: direct Edge WebHID opened the device but the feature read failed; native Windows `HidD_GetFeature` and OpenMouse Bridge worked. A Rust/hidapi port uses the native path.

### 3.3 First read-only request

GET_FEATURE(3) (`HidD_GetFeature` with buffer[0]=3, length 40). Validate length (40 incl. ID / 39 without), ID 3, and that payload[0] in 0..6 and payload[1] in 0..3. Native capture (status-fixture.ts:4):
`03 05 03 31 00 FF 00 00 01 02 03 04 05 06 07 00 FF 00 00 00 FF 00 00 00 FF FF FF 00 00 FF FF FF 00 FF FF FF FF 00 00 00`

### 3.4 Read settings (payload offsets, ID excluded)

| Off | Meaning |
|---|---|
| 0 | DPI index into `[400, 800, 1200, 2400, 3200, 4000, 4800]` (also used as "active stage") |
| 1 | polling index into `[125, 250, 500, 1000]` |
| 2 | lighting: high nibble = mode (0 = Lock Single-Color / static); bit0 = auto colour cycle; bits1-3 other unknown flags. Static iff `(b & 0xF1) == 0` |
| 3 | unknown (preserve) |
| 4,5,6 | static colour in hardware order R, B, G |
| 7..38 | unknown (stage colours, etc.) — preserve |

Fixture decode: DPI 4000, 1000 Hz, mode byte 0x31 → not static, colour #ff0000. Only one DPI (no editable stage table); stage editor shows the 7 fixed values.

### 3.5 Write settings

Read-modify-write of the whole 39-byte payload, never from cached data:
1. GET_FEATURE(3) fresh payload.
2. Modify exactly: DPI → `p[0] = index`; polling → `p[1] = index`; static colour `#RRGGBB` → `p[2] &= 0x0E` (mode 0, auto-cycle off, keep bits1-3), `p[4]=RR, p[5]=BB, p[6]=GG`.
3. If nothing changed, send nothing.
4. SET_FEATURE(3, payload) (native: `[0x03] + 39 bytes`).
5. GET_FEATURE(3) and require byte-exact equality with what was sent; mismatch → lock out until reconnect.
Example: fixture + DPI 2400 → native buffer `03 03 03 31 00 FF 00 00 01 02 …` (only payload[0] changes 05→03; byte 2 stays 0x31 — the vendor app would clobber it with cached data).
Persistence: physical unplug 5 s test retained the last values (doc).

### 3.6 Limits

DPI {400,800,1200,2400,3200,4000,4800}; polling {125,250,500,1000}; wired only; no battery, no sleep, no LOD.

### 3.7 Battery

None (wired).

### 3.8 Dangerous

Firmware/bootloader/DFU/calibration excluded. Feature report 4 (2048 bytes) holds button AND macro storage — a bad write corrupts macros; only replace one 10-byte standard record and verify the full 2048 bytes. Don't use vendor cached defaults.

### 3.9 Not ported

Buttons: feature report 4, 2048-byte payload; bytes 0..13 = seven u16 LE pointers (first ≥48, strictly increasing, ≤2038); slot order Left, Right, Middle, DPI, Forward, Back. Standard record (10 bytes): `[0x20|(slot+1), mask, 0,0,0,0,0,0, FF, FF]` (mask L1 R2 M4 Back8 Fwd16); DPI cycle `[0x40|(slot+1), 0×9]`. Macros, animated lighting effects, brightness, DPI-indicator colours, host profiles.

### 3.10 Test vectors

1. settings.test.ts:15-46 — six vendor-call payloads, e.g. `0305033000ff00…` = 4000 DPI/1000 Hz, `0303033000…` = 2400, `0305003000…` = 125 Hz.
2. settings.test.ts:73-81 — encoders change only offset 0 or 1; byte 2 stays 0x31.
3. settings.test.ts:119-147 — R,B,G channel order: `#0000ff` → payload[4..6] = `00 FF 00`; `#00ff00` → `00 00 FF`.
4. settings.test.ts:112-114 — byte 2 0x3F → 0x0E on static write.
5. hid.test.ts:140-158 — write sequence read:3, write:3 (39 bytes), read:3; payload[1]=2 for 500 Hz.
6. status-fixture.ts:4 — native 40-byte buffer.

### 3.11 Unproven

- Overall verified false; firmware version unknown. DPI/rate mappings come from intercepted vendor API calls (not USB wire captures), confirmed by hardware read-back.
- Vendor UI sends R,G,B but hardware is R,B,G (hardware-tested, driver uses R,B,G).
- Meaning of payload[3] and [7..38] unknown.

---------------------------------------------------------------------------

