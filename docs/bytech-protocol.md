# Bytech / IPI Float 88 (VID 0x372E)

> Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253. The wire facts below were re-derived from that code and its docs/tests; nothing here was measured on hardware by Wispmouse unless a line says so.

## What Wispmouse does with it

`driver/bytech.rs`: detected only (PIDs 1014 / 1015 and nothing else), battery from the basic-info query. The OpenMouse driver has no hardware notes, never reads its writes back and drops edits to inactive stages, so no setting is written.

## Sources (OpenMouse mouse-protocol, AGPL-3.0, commit 7f0c253)

`src/bytech/index.ts`, `src/drivers/bytech/hid.ts`.

---

## Protocol notes

## 4. Bytech / IPI (IPI Float 88, "PIAO")

Files: `src/bytech/index.ts`, `src/drivers/bytech/hid.ts`, `src/drivers/bytech/hid.test.ts`. No docs, no captures. This is the weakest-evidenced of the four.

### 4.1 Device matching

VID `0x372E`. Known PIDs: `0x1014` = IPI Float 88 wireless (receiver), `0x1015` = IPI Float 88 wired (`BYTECH_PIAO_PRODUCT_IDS`). `isSupported` (hid.ts:42-50) does NOT check PID: any VID 0x372E device with a collection (recursive) usagePage `0xFF00`, usage `0x0001`, having feature report ID 3 (length not checked). Picker filter is VID + usagePage/usage only. Wireless iff PID == 0x1014. No verified flag in code.

### 4.2 Transport

- Feature report ID 3, 63-byte body (64 native with ID).
- Every exchange (reads included) = SET_FEATURE(3, request) then GET_FEATURE(3).
- Timing: wait 30 ms, GET; if `reply[3] != request[3]` wait 40 ms and retry, up to 5 GETs; then a 6th GET is returned unvalidated (hid.ts:100-116). Polling write additionally waits 100 ms after.
- Reply ID stripping: if the returned buffer's first byte == 3, strip it; else use as is. (Ambiguous when no ID and CRC == 3.) Offsets below are after stripping.
- No reply checksum validation, no status byte.

Frame (63 bytes):
```
[0] CRC = (sum of bytes 1..62) & 0xFF
[1] 0x50
[2] data length (0 for reads)
[3] command / index (echoed in reply[3])
[4] 0x4F for reads ("O"); 0x35 / 0x3A / 0x31 / 0x32 for writes (see below)
[5] address / sub-index
[6..] data
```
CRC example (hid.test.ts:153-158): `[_,80,10,0…]` → CRC 90.

### 4.3 First read-only request

Sensor query: `E9 50 00 0A 4F 40 00 … 00` (63 bytes). Expect `reply[3] == 0x0A`. Note: this is a SET_FEATURE write of a query command, then GET_FEATURE.

### 4.4 Read settings

Sensor reply (used only if length > 14):

| Off | Meaning |
|---|---|
| 6 | polling: wireless → `b & 7`; wired → `(b & 0x70) >> 4` (code duplicated in both nibbles on wired) |
| 7 | high nibble = active stage + 1 (0 treated as stage 0), low nibble = enabled stage count 1..6 |
| 8 | LOD: 1 = Low (1 mm), 2 = High (2 mm) |
| 9 | debounce ms (0..60) |
| 10 | flags: 0x01 angle snap, 0x02 glass mode, 0x10 ripple, 0x20 motion sync, bits6-7 work-speed mode (0 Normal, 1 High Speed, 2 Game) |
| 13 | sleep in 30-s units (0 → treat as 60 s) |

Polling code → Hz: 0→1000, 1→500, 2→250, 3→125, 4→8000, 5→4000, 6→2000 (unknown → 1000).

Basic info (battery): `22 50 00 02 4F 81 00 …`, expect reply[3]==2; `reply[5]` ≤100 = percent; 0xE4 = 100 %; else unknown.

DPI stages: six queries, step 0..5: `CRC 50 00 00 4F (0x41+step)`; step 0 = `E0 50 00 00 4F 41`. Reply bytes: step 0 → [6..14], steps 1-5 → [5..14], concatenated; first 12 bytes = 6 × u16 LE raw. Decode: `val >= 30000 ? val : (val+1)*50`; keep if 50..42000; need all 6 or fall back to defaults [800,1600,2400,3200,6400,26000]. (Effectively only steps 0 and 1 contribute. All six queries have `[3]==0`, so echo matching cannot tell them apart.) Loaded once per connection.

### 4.5 Write settings (no read-back verification)

- Polling: `CRC 50 01 31 35 01 V`, V = wireless && code≥4 ? code : (code<<4 | code). Examples: wired 1000 `B8 50 01 31 35 01 00`; wired 500 `C9 50 01 31 35 01 11`; wireless 8000 `BC 50 01 31 35 01 04`.
- Sensor block (LOD, debounce, flags): `CRC 50 03 32 35 03 LOD DEB FLAGS`, FLAGS = (mode 1→0x40, 2→0x80) | glass 0x02 | angle 0x01 | ripple 0x10 | motionSync 0x20. Sent whole from cached values (read first). Example LOD 1, debounce 2, motionSync + Game → `60 50 03 32 35 03 01 02 A0`.
- DPI: `CRC 50 06 50 3A 00 S V_lo V_hi FF FF FF`, `S = ((stage+1)&0xF)<<4 | (count&0xF)`, `V = dpi >= 30000 ? dpi : round(dpi/50)-1` (LE). Example (hid.test.ts:126-135): count 4, active stage 0, 800 DPI → `00 50 06 50 3A 00 14 0F 00 FF FF FF` (data[6]=0x14). 42000 DPI stage 1 of 6: `A7 50 06 50 3A 00 16 10 A4 FF FF FF`. The same frame sets active stage, stage count and the active stage's DPI.
- Sleep: `CRC 50 01 31 35 08 U`, U = clamp(round(seconds/30),1,255). Example 300 s → `C9 50 01 31 35 08 0A` (hid.test.ts:98-106).
Pattern (inferred, not stated in code): for write group `[3]=0x31/0x32, [4]=0x35`, `[5]` is an address in the same block that the sensor query reads, with data visible at reply offset `5+addr` (polling addr 1 → off 6, sensor addr 3..5 → off 8..10, sleep addr 8 → off 13).
Persistence: unknown.

### 4.6 Limits

DPI 50..42000 step 50 (≥30000 stored raw), 1..6 stages; polling 125..8000 (8000/4000/2000 via codes 4-6); debounce 0..60; LOD Low/High (no Medium); sleep 30 s units (UI 60..1800 s).

### 4.7 Battery

Basic-info reply[5] (≤100, 0xE4 = full). Charging state not read: driver guesses wired = "Charging", wireless = "Discharging".

### 4.8 Dangerous

Key-map writes `CRC 50 LEN (0x80+chunk) (0x31|0x32 last) OFFSET data…` and key fetch (`[3]=chunk, [4]=0x4F, [5]=chunk`) — not wired into the driver. No firmware/pairing/reset known. Because isSupported ignores PID, any 0x372E device with that collection is claimed — restrict to 1014/1015 in a port.

### 4.9 Not ported

Buttons (action codes, e.g. Left 0x01010100, DPI Loop 0x05040000), key chunk protocol, firmware (driver hardcodes "v0117", never reads it), glass mode (read and preserved, no setter).

### 4.10 Test vectors

1. hid.test.ts:153-158 — CRC: `[_,80,10]` → 90.
2. hid.test.ts:98-106 — sleep 300 s → data[6] = 10.
3. hid.test.ts:126-135 — stage count 4 → data[6] = 0x14.
4. hid.test.ts:37-52 + 69-88 — synthetic reply (with ID at [0]): payload[3]=0x0A, [6]=0 → 1000 Hz, [7]=0x12 → stage 0 of 2, [8]=1 → Low, [9]=2 → 2 ms, [10]=0x20 → motion sync, [13]=2 → 60 s.
5. hid.test.ts:146-151 — polling code 0↔1000, 4↔8000.

### 4.11 Disagreements / unproven

- No hardware notes, captures or verified flag; all from code.
- Test fake reply lacks a CRC slot (payload[0]=0x50), so it does not match the request framing; the comments in the fake are also off by one versus what the code reads. Real reply framing is unconfirmed.
- `setDpiStageValue(stage≠active)` sends the ACTIVE stage's DPI, so edits to inactive stages never reach the device (bug).
- DPI-stage read layout (step 0 from offset 6, others from 5, cap at 14) is odd and only the first two replies matter; echo matching can't tell the six replies apart.
- After 5 echo mismatches the 6th reply is used unvalidated.
- Writes are not read back.
- The read path writes a feature report (SET_FEATURE) — not strictly read-only at the HID level.

