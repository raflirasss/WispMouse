# Dareu "Jm" protocol (VID 0x260D): A950 PRO Mg, A950 Wing

> Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253. The wire facts below were re-derived from that code and its docs/tests; nothing here was measured on hardware by Wispmouse unless a line says so.

## What Wispmouse does with it

`driver/dareu.rs`. Polling (up to 4000 Hz on the receiver, 8000 Hz on the A950 Wing, seen on the real mouse; the cable PRO Mg stops at 1000 Hz), DPI stage values (legacy ids), active stage, all with read-back. Buttons, DPI LED, sleep and profile switching are not whitelisted. Receiver 1154 must report CID 10 / MID 13.

## Sources (OpenMouse mouse-protocol, AGPL-3.0, commit 7f0c253)

`src/dareu/index.ts`, `src/drivers/dareu/hid.ts`.

---

## Protocol notes

## 1. Dareu "Jm" protocol (A950 PRO Mg, A950 Wing)

Files: `src/dareu/index.ts`, `src/dareu/index.test.ts`, `src/drivers/dareu/hid.ts`,
`src/drivers/dareu/hid.test.ts`, `docs/dareu-a950-pro-mg.md`, `docs/dareu-a950-wing.md`.
Framing derived from Dareu's WebHID panel `jmdevice.v_1.3.24.js`.

### 1.1 Device matching

VID `0x260D`. PIDs (`DAREU_PRODUCTS`, index.ts:106-118):

| PID | Vendor model | Name | Transport | verified | Mouse model | pairing check |
|---|---|---|---|---|---|---|
| `0x1117` | TM271F | A950 PRO Mg | wired | **false** | A950 PRO Mg | - |
| `0x1114` | TM265Dongle | 2.4G Receiver | receiver | true | A950 PRO Mg | - |
| `0x1196` | TM275D | A950 Wing | wired | true | A950 Wing | - |
| `0x1154` | TM275DGDongle | 2.4G 8K Receiver | receiver | true | A950 Wing | CID 10 / MID 13 |

`isSupported` (hid.ts:91-102), all must hold on the same device/interface:
- VID == 0x260D and PID in the table.
- Some collection (recursive flatten) with usagePage `0xFF05`, usage `0x00` ("receiver service", no report requirements).
- Some collection with usagePage `0xFF02`, usage `0x02` that has BOTH an input report ID 8 and an output report ID 8, each exactly 16 bytes (sum of reportSize*reportCount / 8 == 16, excluding ID).
WebHID picker filter uses only `{vendorId, productId, usagePage:0xFF02, usage:0x02}` (vendors.ts:370-375).

### 1.2 Transport

- Output report ID `0x08`, 16-byte body (17 bytes with ID). Replies arrive as input report ID `0x08`, 16-byte body.
- No feature reports.
- Strictly one request in flight (driver throws if a waiter exists; test asserts `maxInFlight == 1`). Every public operation is serialized.
- Timeout: 800 ms per request (`RESPONSE_TIMEOUT_MS`).
- Reply matching (`dareuMatchesReply`, index.ts:294-303): reply length 16, `reply[0] != 10` (event 10 = unsolicited, ignore), `reply[0] == request[0]` (command echo). For READ_BUFFER (cmd 8) additionally `reply[2..4] == request[2..4]` (addrHi, addrLo, len). Non-matching input reports are dropped and the wait continues.
- Reply byte 1 is a status: 0 = OK, 1 = refused (observed on TM275DG: refused command has no effect). NOTE: the driver checks status only for device-info (cmd 1) and firmware (18/29). Write acks (cmd 7) are not status-checked; correctness is enforced by read-back.
- Same protocol through receiver and wired; the receiver forwards to the paired mouse.

Frame layout (body, 16 bytes):
```
[0] command
[1] 0x00 (request) / status (reply)
[2] addrHi        (cmd 7/8)
[3] addrLo        (cmd 7/8)
[4] length/param  (cmd 7/8: data length 1..10; cmd 1: 0x08; cmd 15: target)
[5..14] data      (cmd 7: write data; cmd 15: [5]=profile-1)
[15] checksum
```
Commands: 1 GET_DEVICE_INFO, 3 CHECK_ACTIVE, 4 GET_BATTERY, 7 WRITE_BUFFER, 8 READ_BUFFER,
14 GET_ACTIVE_PROFILE, 15 SET_ACTIVE_PROFILE, 18 GET_MOUSE_FIRMWARE, 29 GET_RECEIVER_FIRMWARE.

Checksum (index.ts:217-222) over the report ID 0x08 plus body[0..14]:
```ts
let sum = 0; for (i = 0; i < bytes.length - 1; i++) sum += bytes[i];
return (sum < 55 ? 85 - sum : 341 - sum) & 0xff;   // bytes = [0x08, body[0..14], slot]
```
Rust: `let s: i32 = 8 + body[0..15].sum; ((if s < 55 {85 - s} else {341 - s}) & 0xff) as u8` (two's-complement wrap for sums > 341).
The same function is used for "memory checksums" stored in config memory: for a 1-byte value `v` the stored pair is `[v, ck([v,0])]` = `[v, (v<55 ? 85-v : 341-v) & 0xFF]`; for a 4-byte record `[a,b,c,ck]`, `ck = f(a+b+c)`.

Worked examples (verified against tests):
- CHECK_ACTIVE: sum = 8+3 = 11 → 85-11 = 74 = `0x4A`. Body `03 00 00 00 00 00 00 00 00 00 00 00 00 00 00 4A` (index.test.ts:99).
- GET_BATTERY: `04 00 … 00 49` (index.test.ts:100).
- Memory pair for 100: `[100, 241]` (index.test.ts:102); `ck([1,0]) = 84` (index.test.ts:101).

Buffer read/write chunking: max 10 data bytes per command; address is 16-bit big-endian, range must stay within 0..0xFFFF. Longer ranges split at +10 (index.test.ts:107-111: 25 bytes @0x0FFF → (0x0FFF,10),(0x1009,10),(0x1013,5)). Writes: each command-7 frame is sent and its reply awaited before the next (order matters, see LED).

### 1.3 First read-only request on connect (identify)

Before every operation (`ensureActive`, hid.ts:454-465):
1. CHECK_ACTIVE: body `03 00 00 00 00 00 00 00 00 00 00 00 00 00 00 4A`. Reply: cmd echo 3; `reply[5] == 1` → mouse online; anything else → "mouse offline / asleep / not paired" (stop).
2. Only for PID 0x1154 (product has `pairing`): GET_DEVICE_INFO body `01 00 00 00 08 00 00 00 00 00 00 00 00 00 00 44` (vendor sends 4 random nonce bytes, zeros give same answer; which bytes are the nonce is not stated in code). Valid reply: length 16, `[0]==1`, `[1]==0`, `[4]==8`; CID = `reply[9]`, MID = `reply[10]`. Must equal CID 10, MID 13, else refuse (another mouse model on the shared receiver).
   Captured Wing reply (index.test.ts:78): `01 00 00 00 08 0A 0D 00 00 0A 0D 05 00 00 00 11` → CID 10, MID 13.

For a pure identify step: steps 1 (+2 for 0x1154) are read-only.

### 1.4 Read settings

All config values are in a byte-addressed memory read with cmd 8. Read frame body:
`08 00 AH AL LEN 00 … 00 CK`. Reply: `08 ST AH AL LEN d0 … d(LEN-1) …`; data = `reply[5 .. 5+LEN]`.

Memory map (`DAREU_MEMORY_ADDRESS`, index.ts:147-158), each value followed by its memory checksum byte:

| Addr | Len | Content |
|---|---|---|
| 0 (0x00) | 2 | polling-rate id, ck |
| 2 (0x02) | 4 | stage count (1..5), ck, active stage (0-based), ck |
| 12 (0x0C) | 4×count | legacy DPI stage records (4 bytes each) |
| 76 (0x4C) | 8 | DPI-LED: mode, ck, brightness raw, ck, speed, ck, enabled, ck |
| 82 (0x52) | 2 | (= 76+6) DPI-LED enabled 0/1, ck |
| 96 (0x60) | 4×buttons | button records |
| 173 (0xAD) | 2 | DPI-LED sleep (seconds/10), ck |
| 181 (0xB5) | 2 | mouse sleep enabled 0/1, ck |
| 183 (0xB7) | 2 | mouse sleep timeout (seconds/10), ck |
| 6912 (0x1B00) | - | `dpiExtendedStages`: defined, **never used** |

Polling (read 0,2): verify checksum; id → Hz: `125→8, 250→4, 500→2, 1000→1, 2000→16, 4000→32, 8000→64`. Reject ids not allowed for the model/transport (1.6).
Read frame: `08 00 00 00 02 00 00 00 00 00 00 00 00 00 00 43`.

DPI (hid.ts:375-394):
- Read header (2,4): frame `08 00 00 02 04 00 … 00 3F`. Both pairs must pass checksum; `count = h[0]` in 1..5, `active = h[2]` < count.
- Read `12, count*4` (split by 10). Each record `[xLo, yLo, hi, ck]`, `ck` over first 3 bytes. X id = `r[0] | r[2]<<8`, Y id = `r[1] | r[2]<<8` (shared high byte → X/Y cannot differ in a different 256-band; driver exposes X only, `supportsSeparateDpiAxes=false`).
- Legacy id ↔ DPI (index.ts:393-406), step 50, min 100:
```ts
index = dpi/50 - 1;
id = index < 256 ? index : index < 512 ? (index-256) | 0x4400 : (index-512) | 0x8800;
// decode: high = id>>8; index = high==0 ? id : high==0x44 ? 256+(id&0xff) : high==0x88 ? 512+(id&0xff) : invalid;
dpi = 50*(index+1); valid iff 100 <= dpi <= model max and (dpi-100)%50==0
```
  Examples: 1800 → 35 (0x0023); 30000 → index 599 → 0x8857 (index.test.ts:68-69); 0x4500 → invalid.

DPI LED (76,8) (only if model hasDpiLed): each of 4 pairs checksum-valid; `enabled=b[6]`; mode = 0 if enabled==0 else b[0] (must be 1 or 2); brightness = `round(b[2]*10/255)` must be 1..10; speed = b[4] must be 1..5.
DPI-LED sleep (173,2): `b[0]*10` seconds, must be in {60,180,300,600,1200,1800,2400,0}.
Mouse sleep: (181,2) enabled must be 0/1; 0 → timeout 0 (never). Else (183,2) `b[0]*10` seconds, nonzero and in the list.
Active profile: cmd 14, body `0E 00 … 00 3F`; reply `[0]==14`, `reply[5]` 0..3 → profile `reply[5]+1`.
Firmware: cmd 18 (mouse) body `12 00 … 3B`, cmd 29 (receiver) body `1D 00 … 30`; valid iff `[0]==cmd && [1]==0`; version = `reply[5]<<8 | reply[6]` (displayed `hex(hi).hex2(lo)`, e.g. 0x0218 → "2.18"). TM275DG refuses cmd 29 with status 1.

### 1.5 Write settings

Write frame body: `07 00 AH AL LEN d0..d(LEN-1) 00… CK`, LEN ≤ 10. Every setter: ensureActive → read current record (validates it) → write → read back and compare; mismatch = error. Reply to cmd 7 is awaited but its content is not checked.

- Polling: write `(0, [id, ck])`. Example 4000 Hz on receiver: record `[0x20,0x35]`, frame `07 00 00 00 02 20 35 00 00 00 00 00 00 00 00 EF`.
- DPI stage value (also "set DPI" = active stage): write `(12 + stage*4, [id&0xFF, id&0xFF, id>>8, ck(3 bytes)])`. Worked example (hid.test.ts:169,176-177): 1800 DPI into stage 2 → record `[35,35,0,15]` (sum 70 → 341-70=271&0xFF=15); frame `07 00 00 14 04 23 23 00 0F 00 00 00 00 00 00 D9` (checksum: 8+7+0x14+4+35+35+0+15 = 124 → 341-124 = 217 = 0xD9).
- Stage count: write `(2, [count, ck(count), active', ck(active')])` with `active' = min(active, count-1)`; count 1..5.
- Active stage: write `(4, [stage, ck])`.
- Profile switch: cmd 15, `body[4] = target`, `body[5] = profile-1` (1..4). Target 0x81 for A950 PRO Mg, 0x01 for A950 Wing (0x81 refused through 1154). Example profile 3 target 0x81: `0F 00 00 00 81 02 00 … BB`; Wing: `0F 00 00 00 01 02 00 … 3B`. Confirm with cmd 14.
- DPI LED (PRO Mg only), strict order, each ack awaited (hid.test.ts:197):
  - mode 0 (off): write `(82,[0,ck])` only.
  - mode 1/2: `(82,[1,ck])`, `(76,[mode,ck])`, `(78,[floor(255*brightness/10), ck])`, `(80,[speed,ck])`. Example mode 2, brightness 4, speed 5 → writes at 82 val 1, 76 val 2, 78 val 102, 80 val 5.
- DPI-LED sleep: `(173, [seconds/10, ck])`.
- Mouse sleep: seconds 0 → `(181,[0,ck])`; else `(181,[1,ck])` then `(183,[seconds/10,ck])`.
Persistence: writes go to the mouse's onboard config memory (4 onboard banks/profiles); docs report read-back on hardware but no explicit power-cycle test.

### 1.6 Per-model limits

| | A950 PRO Mg (1117 wired, 1114 receiver) | A950 Wing (1196 wired, 1154 receiver) |
|---|---|---|
| DPI | 100..26000 step 50 | 100..30000 step 50 |
| Polling wired | 125,250,500,1000 | 125..8000 (all 7) |
| Polling receiver | 125,250,500,1000,2000,4000 | 125..8000 (all 7) |
| Buttons | 6 (L,R,M,Back,Fwd,DPI) | 5 (no DPI button) |
| DPI LED | yes | no (records exist but ignored) |
| Profile target | 0x81 | 0x01 |
DPI stages: 1..5. Profiles: 4. Sleep list (s): 60,180,300,600,1200,1800,2400,0.

### 1.7 Battery

cmd 4, body `04 00 … 49`. Reply `[0]==4`, `percent = reply[5]` (must be ≤100), `status = reply[6]`: 1 or 2 = charging; 0 = discharging (or "Full" if percent==100); other = unknown. Example reply percent 87, status 1 (index.test.ts:141-145).

### 1.8 Dangerous / never sent

Firmware, reset, calibration, pairing, macro-write commands (not implemented; opcodes not in code). Do not write memory outside the listed records. 0x1B00 extended DPI area untouched.

### 1.9 Not ported (mention only)

Button records at 96+4*i: `[1, mask, 0, ck]` mouse buttons (mask L=1,R=2,M=4,Back=8,Fwd=16), `[2, n, 0, ck]` DPI cycle/up/down (1/2/3); macro/unknown records read-only. Profiles beyond switching. DPI-LED.

### 1.10 Test vectors

1. index.test.ts:75 — device-info request: body[0]=1, body[4]=8, body[15]=68 (0x44).
2. index.test.ts:78-80 — captured info reply `01 00 00 00 08 0A 0D 00 00 0A 0D 05 00 00 00 11` → {cid 10, mid 13}.
3. index.test.ts:99-102 — CHECK_ACTIVE ck 74, BATTERY ck 73, ck([1,0])=84, mem pair 100→[100,241].
4. index.test.ts:107-111 — read split of 25 bytes at 0x0FFF.
5. index.test.ts:132-133 — write split: `(96, 1..12)` → `[7,0,0,96,10,1..10]` and `[7,0,0,106,2,11,12]`.
6. hid.test.ts:176-180 — after setDpi(1800) stage-2 record `[35,35,0,15]`; polling 4000 → mem[0]=32; button "Forward" on DPI button `[2,2,0,81]`.
7. index.test.ts:68-69 — 30000 DPI ↔ 0x8857.

### 1.11 Disagreements / unproven

- Wired A950 PRO Mg (0x1117) is not hardware-verified.
- Write-ack status (reply[1]) is ignored; only read-back proves the write.
- Device-info nonce byte positions are not documented in code (zeros work).
- Battery status values other than 0/1/2 unknown. Over USB the Wing reports "charging".
- `isSupported` requires the 0xFF05 service collection; on Windows hidapi verify it exists on the same interface but send on the 0xFF02 path.

---------------------------------------------------------------------------

