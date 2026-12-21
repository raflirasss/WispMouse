# A4Tech Bloody R36 Ultra, AULA SC590 Pro, Amkette XS / XS Flow

> Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253. The wire facts below were re-derived from that code and its docs/tests; nothing here was measured on hardware by Wispmouse unless a line says so.

## What Wispmouse does with it

`driver/a4tech.rs`: live CPI (100..6000) and 1000 / 2000 Hz through opcode 0x0D with the count echoed; the family word 0x0438 is checked first; unlock, memory, flash, brightness and the Bloody W70 Max are not whitelisted. `driver/aula590.rs`: polling and the PAW3311 DPI block with read-back; other sensor chips are left alone. `driver/amkette.rs`: only the XS Flow gen 1 receiver (32C2:0066), listen-only. The Amkette XS series (04F3:026D / 026E / 026F, section A) is NOT in the driver: its ids are already listed by `noir.rs` (Noir M2), which shares the Ryunix firmware.

## Sources (OpenMouse mouse-protocol, AGPL-3.0, commit 7f0c253)

`src/amkette/xs.ts`, `src/amkette/xs-flow.ts`, `src/ryunix/protocol.ts`, `src/ryunix/kyu-pro-mx1.ts`, `src/drivers/amkette/xs-hid.ts`, `src/drivers/amkette/xs-flow-hid.ts`, `src/a4tech/index.ts`, `src/drivers/a4tech/a4tech-hid.ts`, `src/aula/sc590-pro.ts`, `src/drivers/aula/sc590-pro-hid.ts`.

---

## Protocol notes

Source: OpenMouse `mouse-protocol` (AGPL-3.0), commit 7f0c253. This is a description of the
wire behaviour only, written so the protocols can be re-implemented without the TS source.
Conventions: all bytes are hex. "frame" = bytes as on the wire **including** the report id
when the text says so. WebHID's `sendFeatureReport(id, data)` takes `data` **without** the id;
hidapi `send_feature_report` wants `[id, ...data]`. Lengths are given both ways.

---------------------------------------------------------------------------------------------

## A. Amkette XS series (XS Flow 2 Speed / XS Flow Plus / XS Natural Plus) — "Ryunix" protocol

The Amkette XS mice run the same OEM firmware as the Ryunix Kyu Pro MX1 (VID 0x04F3 — note
this VID belongs to Elan and is shared with many devices). Codec: `src/ryunix/protocol.ts`,
`src/ryunix/kyu-pro-mx1.ts`; identity: `src/amkette/xs.ts`; driver
`src/drivers/amkette/xs-hid.ts`. Evidence: reverse-engineered from Amkette's public WebHID
configurator (support.amkette.com/webapp/xs_flow_2_speed/ etc.), plus probes of one owned
XS Flow 2 Speed (see `docs/amkette-xs-flow-testing.md`).

### A1. Device matching

| Path | VID | PID | Usage page | Usage |
|---|---|---|---|---|
| Bluetooth LE | 0x04F3 | 0x026D | 0x000A | 0x00 |
| USB cable | 0x04F3 | 0x026E | 0x000A | 0x00 |
| 2.4 GHz receiver | 0x04F3 | 0x026F | 0x000A | 0x00 |

`AmketteXsHidClient.isSupported`:
```
vendorId == 0x04F3
&& productId in {0x026D, 0x026E, 0x026F}
&& some collection (searched RECURSIVELY through children) has usagePage 0x0A, usage 0x00
   AND declares feature report id 0x05
&& NO collection anywhere has usagePage 0x0A, usage 0xC7   // 0xC7 = Ryunix Kyu Pro MX1, read-only driver
```
The usage (0x00 vs 0xC7) is the *only* thing that separates Amkette from Ryunix (one unit of
each seen). On Windows each top-level collection is its own HID device, so a device exposing
both would appear twice. Amkette's configurator treats any PID other than 026E/026F as Bluetooth.

Model is refined (never inferred from IDs) by product string, compared after
`trim().lower()` and removing whitespace/`_`/`-`:

| Model | USB product string | BLE name | Lighting scheme | verified |
|---|---|---|---|---|
| XS Flow 2 Speed | `XS Speed` | `XS speed 1`/`2`/`3` (slot number appended) | 1 | true (only slot 2 seen) |
| XS Flow Plus | `XS Flow+` | unknown | 3 | false |
| XS Natural Plus | `XS Natural+` | unknown | 4 (no lighting) | false |

Receiver reports generic `2.4G Wireless Receiver` (regex `/receiver|dongle/i` = not a model
name). macOS shows no USB product string; Windows reports `XS Speed`. Unnamed → "XS series".

Collection contents (from test harness + doc): feature reports 0x05 and 0x06, input report
0x04; on BLE also reports 0xBC–0xBF (see A11).

### A2. Transport

- Feature report 0x05 (GET only): "status request". Reading it makes the mouse emit **input
  report 0x04** (telemetry). The 0x05 feature payload itself is `31 30 31 30 01 01` (ASCII
  "1010", meaning unknown, identical on all three paths) and is ignored.
- Feature report 0x06 SET: 31-byte command frame (excluding report id; 32 bytes with id).
- Feature report 0x06 GET: acknowledgement; byte index 1 (of the returned data, id-excluded
  as WebHID returns it) `== 0x01` means accepted. The test fake returns `[00, ack]`; doc
  shows "`06 00` became `06 01`" i.e. with id at 0 and ack at 1. **Ambiguity:** WebHID
  `receiveFeatureReport` on Chromium normally returns the report id at byte 0 — the doc's
  `06 01` dump is consistent with that, so check `buf[1] == 1` where `buf[0]` is the id 0x06.
- Input report 0x04: telemetry, 6 or 9 data bytes (id excluded).
- No push: the mouse sends telemetry only on request (feature 0x05 GET), not on change.

Timing used by the driver (all from `xs-hid.ts`):
- Command send: up to 3 attempts. Before attempt n (0-based) wait `100 + 50*n` ms, SET 0x06,
  then poll ack: wait 60 ms → GET 0x06; wait 90 → GET; wait 150 → GET; wait 300 → GET
  (cumulative 60/150/300/600 ms). First ack with byte1==1 succeeds. Over the 2.4 GHz receiver
  the ack read 0 at 60 ms and 1 from 150 ms; one write never acked and a re-send was.
  Bluetooth acks immediately. Ack carries no sequence number.
- Multi-frame writes (DPI X, DPI Y, colours; buttons pair): 200 ms gap between frames.
- Status read: GET 0x05, then wait up to 300 ms for an input report 0x04.
- Confirm after a write: up to 4 polls, each GET 0x05 + wait up to 400 ms for a fresh 0x04
  whose decoded value matches; if a fresh report arrives but does not match → error; if no
  fresh report at all → the write is judged by its ack alone.
- All commands on one handle must be serialised (ack has no sequence id).

### A3. First read-only request on connect

`open()` → GET feature report 0x05 (no SET needed; 31-byte buffer in the fake, 6-byte payload
`31 30 31 30 01 01` on hardware), then wait for input report 0x04. That is the identify step.

Telemetry (input report 0x04, id excluded), decoder `decodeKyuProMx1Telemetry`:

| Off | Meaning |
|---|---|
| 0 | link/active: must be 0 or 1 |
| 1 | active DPI stage, 0-based |
| 2 | polling code (table below); unknown code → reject report |
| 3 | battery percent, must be ≤ 100 (0x64) |
| 4 | battery status: 0 discharging, 1 charging, 2 = on USB power and full (read as "Full" only if pct==100); >2 → reject report |
| 5 | LED mode code (0 Off, 1 Spectrum/Rainbow flow, 2 Breathe, 3 Steady/Static, 4 Neon, 5 Marquee, 6 Rainbow steady, 7 Wave) — unknown codes kept raw |
| 6 | unknown (0) |
| 7 | (optional, len>7) max polling class: 1→≤1000, 2→≤2000, 4→≤4000, 8→≤8000, 0x31→125/250 only; else 125–1000 |
| 8 | (optional, len>8) sensor type; 0 → null (unknown) |

Reject if `len < 6`. Captured bodies: USB `01 02 01 64 02 00 00 01 20` (stage index 2, 1000 Hz,
100 %, status 2, LED off, class 1, sensor 0x20 = PAW3220); receiver
`01 02 01 64 00 02 00 01 20`; BLE `01 02 04 64 00 02 00 31 20` (250 Hz, class 0x31).

Polling codes (both telemetry byte 2 and write payload):
`0x08=125, 0x04=250, 0x02=500, 0x01=1000, 0x11=2000, 0x12=4000, 0x14=8000`.

Sensors (telemetry byte 8): name / maxDpi / wire step / vendor default 8-slot table
```
0x11 3311 12000 100 [400,800,1600,2400,3200,6400,12000,12000]
0x95 3395 26000  50 [400,800,1600,3200,6400,26000,26000,26000]
0x50 3950 30000  50 [400,800,1600,3200,6400,30000,30000,30000]
0x20 3220  8000 100 [400,800,1600,2400,3200,6400,8000,8000]   <- default if unknown/null
0x12 3212  4800 100 [400,800,1200,1600,2400,3200,4800,4800]
0x09 3809  6000 100 [400,800,1600,2400,3200,4800,6000,6000]
0x03 S203  6400 100 [400,800,1200,1600,2400,3200,6400,6400]
0x06 S205 12800 100 [400,800,1600,2400,3200,6400,12800,12800]
0x70 OM70 30000 100 [400,800,1600,3200,6400,30000,30000,30000]
```

### A4. Read settings

Readable (telemetry only): battery %, battery status, active DPI stage, polling rate, LED
effect code, max-polling class, sensor type.
**Write-only** (never readable): DPI stage values and count, stage colours, lift-off,
sleep time, wake/light-on-move, angle snapping, motion sync, ripple control, button map,
lighting brightness and speed (tested differentially: no readable byte changes). A Rust port
must keep its own "last written" cache and show vendor defaults until then: 7 stages from the
sensor table, active stage from telemetry, 2 mm lift-off, 1 min sleep, angle snapping off,
motion sync on, ripple off, brightness level 4, speed 3, colours
`#ff0000 #00ff00 #0000ff #ffff00 #00ffff #ff00ff #ffffff #ffffff`.

### A5. Write settings

Frame (31 bytes, sent as feature report 0x06; prepend 0x06 for hidapi → 32 bytes):
```
[0] command  [1] sequence  [2] sub  [3] checksum  [4..30] payload, padded
```
Build: body = 30 bytes = `[command, seq, sub, payload...]` padded with `pad` (0xFF by default,
0x00 for polling rate and reset). `checksum = (6 + sum(body)) & 0xFF` (the 6 is the report id).
Frame = body[0..3] ++ [checksum] ++ body[3..30]. Payload max 27 bytes.
```ts
let checksum = 6; for (const byte of body) checksum += byte;
frame.set(body.subarray(0, 3), 0); frame[3] = checksum & 0xff; frame.set(body.subarray(3), 4);
```
Sequence: per connection counter, pre-incremented per frame, `(n+1) & 0xFF` (first frame = 1).

Commands:

| Cmd | Name | sub | payload | pad |
|---|---|---|---|---|
| 0x01 | buttons | 0x02 then 0x12 | 9×3 bytes (positions 0-8) / 3 bytes (position 9) | FF |
| 0x02 | DPI table | 0x02 = X axis, 0x12 = Y axis | see below | FF |
| 0x03 | DPI stage colours | 0x01 | 8 × RGB (24 bytes) | FF |
| 0x04 | polling rate | 0x01 | [code] | **00** |
| 0x05 | lift-off | 0x01 | [mm] (1 or 2 only) | FF |
| 0x06 | lighting | 0x01 | [FF, effect, (brightness<<4)\|speed, direction] | FF |
| 0x07 | power | 0x01 | [sleepMinutes 1..15, wakeOnMove 0/1, lightOnMove 0/1] | FF |
| 0x08 | sensor options | 0x01 | [angleSnap, motionSync, ripple] each 0/1 | FF |
| 0x0F | factory reset | 0x01 | [FF] | 00 — **do not use** |
| 0x10/0x11 | macro write/erase | — | not encoded | — |

DPI table payload (`ryunixSetDpiFrame`): `[activeStage (0-based), enableMask = (1<<count)-1,
then 8 slots × u16 little-endian]`. count 1..7, active < count. Each used slot:
DPI must be multiple of 100 in 200..sensor.maxDpi; `wire = floor(dpi / sensor.step) - 1`
(step 100 or 50 per sensor). Unused slots = `FF FF`. Driver clamps user DPI:
`round(dpi/100)*100`, then clamp to [200, maxDpi].

Lighting payload: brightness field only for effects 3 (Steady) and 6 (Rainbow steady),
level 1..4 clamped, default 4, placed in high nibble; speed only for effects 1,2,4,5,7,
1..3 clamped, default 3, low nibble; otherwise 0. Direction byte (Rainbow flow) default 0.
Driver only offers scheme 1 effects `[3 Steady, 2 Breathe, 0 Off]`; scheme 4 (Natural Plus) = none.

Button codes are 3 bytes `[kind,a,b]` (e.g. Left `10 01 00`, DPI cycle `40 01 00`, mode switch
`60 01 00`, keyboard `70 mod key`, consumer `80 lo hi`). Factory layout (firmware order,
10 positions): `10 01 00 | 10 02 00 | 10 04 00 | 10 08 00 | 10 10 00 | 60 08 00 | 40 01 00 |
60 06 00 | 60 07 00 | 60 01 00`. Every button write sends all 10.

Ordering / apply:
- Polling: send 0x04, confirm via telemetry byte 2.
- DPI (any DPI edit and **active stage selection**): send 0x02/sub 0x02 (X), 200 ms,
  0x02/sub 0x12 (Y, identical payload), 200 ms, 0x03 colours. Active stage can only be changed
  by a full table write. Confirm stage via telemetry byte 1. **Do not write DPI until telemetry
  has reported a sensor type (byte 8 non-zero)** — wire value depends on 50/100 step.
- Lighting: confirm effect code via telemetry byte 5.
- Others: ack only.
- Persistence: no separate save command exists in the protocol; writes are accepted by the
  firmware directly (vendor app sends no commit). Whether they survive power-off is not
  documented in the repo.

Worked checksum examples (computed with the vendor framing re-implemented in the test):
```
polling 1000 Hz, seq 5 : 04 05 01 11 01 00×26                     (6+4+5+1+1 = 0x11)
lift-off 2 mm, seq 3   : 05 03 01 F7 02 FF×26                     (test asserts [3]=0xF7)
reset, seq 1           : 0F 01 01 16 FF 00×26                     (test asserts [3]=0x16)
Steady bright 3, seq 7 : 06 07 01 2F FF 03 30 00 FF×23            (test asserts [3]=0x2F)
DPI 3220 [400,800,1600] active 1, seq 2:
                         02 02 02 1A 01 07 03 00 07 00 0F 00 FF×19
power 5 min wake=1, seq 9: 07 09 01 05 05 01 00 FF×24
```

### A6. Per-model limits
DPI min 200, step 100 (UI), max = sensor maxDpi; ≤ 7 stages (8 wire slots, 8th always FF FF).
Polling list from telemetry byte 7 (BLE = 125/250 only). Lift-off 1 or 2 mm. Sleep 1–15 min.
XS Natural Plus: no lighting. XS Flow Plus: 7 effects in codec, unmapped/untested.

### A7. Battery
Telemetry byte 3 = percent, byte 4 = status (0 discharging, 1 charging, 2 full on USB @100 %).
Available on all three paths.

### A8. Dangerous
- 0x0F factory reset. 0x10/0x11 macro write/erase (not encoded).
- Remapping position 9 (bottom mode switch, `60 01 00`) — could lose the 2.4G/BT/USB switch;
  the driver never exposes it and always re-sends `60 01 00`.
- Writing 0xFF FF FF into button slots (meaning unknown on this firmware).
- Any DPI table write replaces the whole table on the mouse (stages set by another tool lost).

### A9. Not ported (mention only)
Button remap (encoded above, unverified on HW), macros, lighting colours (Breathe uses the
active stage colour), stage colour UI, XS Flow Plus effects.

### A10. Test vectors
- `src/ryunix/protocol.test.ts:37-44` — reset/polling/lift-off frames vs vendor framing; `[3]` = 0x16 / 0xF7.
- `src/ryunix/protocol.test.ts:72-83` — DPI frame `vendorFrame([2,2,2,1,0b111,3,0,7,0,15,0,...FF×10],FF)`; 3395 sensor `[400,26000]` → bytes 6..9 = `07 00 07 02`; Y axis sub 0x12.
- `src/ryunix/protocol.test.ts:116-127` — lighting `vendorFrame([6,7,1,255,3,48,0],255)`, `[3]=0x2F`; clamps.
- `src/ryunix/protocol.test.ts:129-137` — power `vendorFrame([7,9,1,5,1,0],255)`, sensor opts `vendorFrame([8,2,1,1,0,1],255)`.
- `src/ryunix/kyu-pro-mx1.test.ts:59-75` — captured wired XS telemetry `01 02 01 64 02 00 00 01 20`.
- `src/drivers/amkette/xs-hid.test.ts:347-361` (polling write header `04 01 01`, data[4]=0x01, ack read from report 6), `:407-422` (first DPI write sends `[02,02],[02,12],[03,01]`, x[4]=2, x[5]=0x7F), `:434-447` (stage 1 select: x[4]=0, x[6..7]=`03 00`).

### A11. Disagreements / unproven
- Verified on HW: telemetry on all paths; polling write + confirm (USB); Breathe write (USB);
  lift-off ack (BLE, receiver); lighting effects (receiver); DPI stage select (USB).
  **Unverified:** single stage value edits, colours, sleep, sensor toggles, buttons,
  >1000 Hz, any write via receiver/BT through the driver, Flow Plus / Natural Plus.
- Reports 0xBC/0xBD/0xBF (BLE) echo the last received command frame incl. report id
  (e.g. `06 05 71 01 64 01`); 0xBE refuses reads; receiver returns nothing for them. Could be
  used to confirm receipt on BLE; not used.
- macOS `IOHIDDeviceSetReport` returned 0xE00002BC on BLE writes that were nevertheless applied.
- Whether 0x026D is kept on BT slots 1 and 3 is unchecked.
- Amkette's other configurator (Phantom Air Wireless) uses VID **0xB6A4** — the same VID as
  the AULA SC590 Pro in section D. Different product, not covered.

---------------------------------------------------------------------------------------------

## B. Amkette XS Flow (first generation, BLE name "AMK XS Flow1") — listen-only

Files: `src/amkette/xs-flow.ts`, `src/drivers/amkette/xs-flow-hid.ts`, `docs/amkette-xs-flow-1.md`.
Different chip (Beijing OnMicro OM6621). **No command protocol is known; the driver sends nothing.**

### B1. Matching
| Path | VID | PID | product string | vendor collection |
|---|---|---|---|---|
| 2.4 GHz receiver | 0x32C2 | 0x0066 | `2.4G Wireless` | usage page 0xFFB5, usage 0x01 (interface 1) |
| Bluetooth LE | 0x32C2 | 0x6621 | `AMK XS Flow1` | none (pointer/keyboard/consumer/system only) |

`isSupported`: VID 0x32C2 AND (PID 0x6621 unconditionally, OR PID 0x0066 with a collection —
recursive — on page 0xFFB5, usage 0x01 that declares **input** report 0xB5).
WebHID filters: `{32C2,0066,page FFB5,usage 01}`, `{32C2,6621}`.
Vendor collection descriptor: `06 b5 ff 09 01 a1 01 85 b5 09 02 15 00 26 ff 00 75 08 95 07 81 02
09 02 15 00 26 ff 00 75 08 95 07 91 02 c0` → report 0xB5, 7-byte input + 7-byte output.

### B2. Transport
Input reports only, report id 0xB5, 7 data bytes (8 with id). Nothing is polled.

### B3. First read-only request
None. Open and listen. Stage is unknown until the user presses the DPI button.

### B4. Read
Input `b5 66 bc 2f 2c e0 40 NN` (id first) on every DPI-button press: `NN` = stage 0..4 →
400/800/1600/2400/3200 (default stage 2 = 1600). Decoder (body = id excluded):
`reportId==0xB5 && len>=7 && body[0]==0x66 && body[6] < 5 → stage = body[6]`. Bytes 1-5
(`bc 2f 2c e0 40`) look like a link id, **not checked** (may differ per unit).
`b5 67 bc 2f 2c e0 40 00` at wake/reconnect: ignored for data, but any receiver report means
"mouse is on the receiver now". No polling, battery or settings data on the receiver.
Link tracking: BLE device present ⇒ receiver idle; any receiver report ⇒ receiver active;
stage forgotten on each link change and on close.

### B5. Write
None. Write-only nothing; everything is read-only.

### B6. Limits
Fixed stages [400, 800, 1600, 2400, 3200]. No polling options.

### B7. Battery
Not on HID. Over BLE: standard GATT Battery Service (read 95 % once). Receiver: none.

### B8. Dangerous
- Output report 0xB5 (unknown command channel) — one probe sending the DPI event back
  (`b5 66 bc 2f 2c e0 40 01`) changed nothing, receiver answered `b5 67`. Do not send anything.
- BLE GATT: Nordic-style Secure DFU (`FE59`, control point `8EC90001…`, packet `8EC90002…`) =
  firmware update, never write. Vendor service `2EB70001-C5F5-4F60-9FB8-838830DAEA50`
  (char `2EB70002…` read/notify only).

### B9. Not ported
Everything except the DPI-stage event.

### B10. Test vectors
- `src/drivers/amkette/xs-flow-hid.test.ts:10-11` — `DPI_PRESS(n) = b5 66 bc 2f 2c e0 40 n`, `WAKE = b5 67 bc 2f 2c e0 40 00`.
- `:57-66` — stages 0..4 decode; stage 5 → null; WAKE → null; id 0x02 → null; truncated (5-byte body) → null.
- `:68-84` — matching (0x0067 rejected, VID 04F3 rejected, page 0xFF00 rejected, pointer-only receiver rejected; BLE pointer-only accepted); filters.
- `:108-117` — presses from default give stages 3,4,0,1,2 → 2400,3200,400,800,1600.

### B11. Unproven
Meaning of 0x67 and bytes 1-5; whether other units send the same constant bytes; the whole
output-report command set. Only one unit on macOS observed.

---------------------------------------------------------------------------------------------

## C. A4Tech Bloody R36 Ultra (09DA:FA38, page 0xFF32, feature report 7)

Files: `src/a4tech/index.ts`, `src/drivers/a4tech/a4tech-hid.ts`, `docs/a4tech-r36-ultra.md`.
One unit: R36-ULTRA-BK, 2.4 GHz WaveLink receiver, firmware 0x15, configuration family 0x0438.

### C1. Matching
`isSupported`: VID 0x09DA AND PID == 0xFA38 AND some collection (recursive) with
usagePage 0xFF32 that declares **feature** report id 7. Usage is not checked in code (the
real collection is usage 0x0438 → `ff32:0438`, Windows path `MI_02&COL04`). WebHID filter:
`{09DA, FA38, usagePage FF32}`. A4Tech uses 0x09DA for mice, keyboards and audio, so PID +
collection are both required. **Real model gate = family check** (C3): anything other than
family 0x0438 is refused before any write.

Interfaces: MI_00 boot keyboard (macros), MI_01 boot mouse, MI_02 NKRO kbd/system/consumer +
vendor ff32:0438 (reports 1-4, 7).

### C2. Transport
- Feature report id 7, **64 bytes including the id** (63 data bytes via WebHID;
  `HidD_Set/GetFeature` buffer must be exactly 64 with id 7 at [0]; other lengths rejected).
- No checksum. Unused bytes zero.
- Request: SET feature `07 <opcode> ...` (zero-padded to 64). Reply: GET feature 7; the reply
  is the request echoed with the answer starting at byte 8. The driver re-inserts the id
  if the platform strips it (`payload[0]==7` → already full frame).
- Status comes back as an **input report** id 7 (64 bytes incl. id), NOT as the feature reply.
  WebHID event data excludes the id; the driver accepts data that does or does not start with 07.
  The R36 test captures were read via `HidD_GetInputReport`.
- Timing: status request = up to 4 × (SET `07 06`, wait 150 ms, check latest input report).
  No background polling: "a second read of the cached handle comes back all zeros once the
  mouse idles" — read status only on demand.
- One queue per device (serialised).

### C3. First read-only request on connect (identify)
SET `07 1F 00×62`, then GET feature 7. Captured reply (`index.test.ts:23-27`):
```
07 1F 00 00 00 00 00 00 00 22 38 04 15 00 01 00 0F 00 00 00 ...
```
Validate: `len >= 16 && reply[0] == 0x07 && reply[1] == 0x1F`.
`flags = reply[9]` (0x22), `family = reply[10] | reply[11]<<8` (0x0438, LE),
`firmware = reply[12]` (0x15). Refuse unless family == 0x0438. This is done before every
read and write.
Other captured read-only replies (not used by the driver): `07 29` → unit id/date-like bytes;
`07 05` → `... 01 01 e8 03 00 24 00 26 …` (0x03E8 at 10-11); `07 11` → brightness level 3;
`07 1E` → `15 02 02`.

### C4. Read settings (active sensitivity + rate)
```
SET 07 09 00 00 00 00 00 00 01   (00-padded)   status reporting ON  (byte 8 = 01)
SET 07 06                        (×≤4, 150 ms wait each) ask for one status report
SET 07 09                        (all zero)    status reporting OFF (always, in finally)
```
Status input report (offsets incl. id):
```
07 01 07 01 02 00 40 00 <B8> <B9> <B10> <B11> <B12> <B13> 00 00 ...
```
Parser `a4techParseStatus`: requires `len>=16, [0]==07, [1]==01`, `1 <= B8 <= 5`.
| Byte | Meaning |
|---|---|
| 2 | flags, unrelated |
| 8 | `levelCount` (value 04 on the unit; see C11 for its meaning) |
| 9 | active level, **1-based** |
| 10, 11 | X / Y scale; 0x40 = linked preset |
| 12 | CPI code |
| 13 | polling code: 0x01 = 1000 Hz, 0x11 = 2000 Hz (anything else → driver errors) |

Displayed CPI = `(code + 1) * 44 - 22` (0x48 → 3190; 0x16 → 990). Scaled presets (scale ≠ 0x40)
cannot be decoded (need sensor table, not available).
Readable: active level, scales, CPI code, polling. Not readable: the per-level preset table
(not found in memory dump), battery, lighting (brightness level only via `07 11`, unused).

Recovery: after the vendor utility ran or after a USB-cable session, the 07 01 input
report streams unrelated bytes (`... 84 2f 00 0d 0c ..` at 8..12, B8=0x84 fails the 1..5
check). Fix: one `07 0D` write repeating the last known good status values, then request
status again. Only possible if a good status was seen earlier this session.

### C5. Write settings (live sensitivity, opcode 0x0D)
```
offset: 0  1  2  3  4  5  6  7  8      9      10  11  12    13    14
        07 0D 00 00 00 00 00 00 count  level  sx  sy  code  rate  00   (zero-pad to 64)
```
- `count` = status B8 echoed **unchanged** (every verified write carried the 04 the mouse reported).
- `level` = status B9 − 1 (zero-based); refuse if `< 0` or `>= count`.
- `sx, sy` = 0x40, 0x40 for a linked preset.
- `code = floor((CPI + 22) / 44) - 1`, CPI integer 100..12000, refuse if code > 0xFF
  (so effective max 11200 → 0xFE; 12000 refused). 800→0x11, 1000→0x16, 1200→0x1A, 3200→0x48.
  Driver further restricts setDpi to 100..6000.
- `rate` = 0x01 (1000 Hz) or 0x11 (2000 Hz). For a DPI change re-send the current rate code
  (refuse if status rate unknown). For a rate change re-send current sx/sy/code.
- Confirm: request status again; DPI must read back `B12 == code`; rate must read back
  matching rate.
- No checksum, no save/commit command. The doc calls the write **volatile** (applies
  immediately, not stored in any preset table visible in the dump); persistence across power
  cycle not documented.

Worked example (`a4tech-hid.test.ts:151-162`, status reports count 04, level 04, rate 01):
setDpi(3200) sends `07 0D 00 00 00 00 00 00 04 03 40 40 48 01 00…` → WebHID data
`0D 00 00 00 00 00 00 04 03 40 40 48 01 00…` (63 bytes). Returned CPI 3190.
Verified HW round-trips (doc): `… 04 00 40 40 16 11` → status 12=16, 13=11;
`… 04 04 40 40 48 11`; `… 04 04 40 40 48 02` → 13=02; `… 04 04 40 40 48 01` → 13=01.

### C6. Limits
Polling 1000/2000 only (125/250/500 codes 08/04/02 are ignored by the mouse — "leaves the mouse
on its current rate"; but see C11). DPI driver range 100..6000, UI grid 100-step (60 values);
codec 100..11200. Factory table starts at `04 04 40 40 48 11` (level 4, 3200, 2000 Hz).

### C7. Battery
None. Opcode sweep 00-2F (with/without unlock) answers nothing battery-like; memory dump has
no battery record; the vendor DLL's `GetBatteryValue` frame (`00 00 00 00 8b 00 00 00 00 00 74`)
is for a `ff02:0006` (Pro/Duo) family and returns nothing here. Report `null`.

### C8. Dangerous / avoid
- `0x25` unlock (`07 25 00 00 52 49 18 22 01`) + `0x02` memory reads (`07 02 00 hi lo words`,
  ≤28 words, reply data at byte 8): read-only and harmless per doc, but not needed.
- `0x2F` configBlock write (block checksum: word2 = Σ words[4..], word3 = Σ index·word,
  mod 2^16) — never attempted on this unit; flash risk.
- `0x11` brightness write, OpenRGB `07 03 06 01/02` lighting — no confirmed effect byte.
- `07 0D` with a different `count` (would rewrite the preset table) or level ≥ count.
- Vendor firmware updater; opcode sweeps.
- Do not background-poll status (returns zeros / clobbers state).

### C9. Not ported
Battery, RGB, separate X/Y CPI (scaled presets), onboard preset table edits, buttons/macros
(button block at 0x2600 in memory: `21 xx` key press, `20 xx` release, `24 0x` mouse button).

### C10. Test vectors
- `src/a4tech/index.test.ts:23-37` — INFO reply → `{family:0x0438, firmware:0x15, flags:0x22}`.
- `src/a4tech/index.test.ts:30-53` — STATUS `07 01 07 01 02 00 40 00 04 04 40 40 48 11 00 00` → `{levelCount:4, level:4, scaleX:0x40, scaleY:0x40, code:0x48, pollingCode:0x11}`.
- `src/a4tech/index.test.ts:63-79` — CPI codes 800→0x11, 1000→0x16, 1200→0x1A, 3200→0x48, 11200→0xFE, 12000 throws; 0x16→1012 (nominal 990), 0x48→3212, 0x91→6424.
- `src/a4tech/index.test.ts:95-103` — `a4techSensitivityRequest(4,2,linked(3200),0x01)` = `00 00 00 00 00 00 04 02 40 40 48 01 00` (body after `07 0D`).
- `src/a4tech/r36-ultra.test.ts:15-42` — captured 1000 Hz (`…48 01`) and 2000 Hz (`…48 11`) status frames.
- `src/drivers/a4tech/a4tech-hid.test.ts:151-171` — setDpi frame `07 0D 00×6 04 03 40 40 48 01`; setPollingRate keeps code 0x48 and writes rate 0x11.

### C11. Disagreements / unproven
- **Byte 8 semantics.** Doc table: "number of presets minus one (4 presets → 04)" and
  "active level 1-based (levels 1..4)". Code comment: "levels 1..5 for a table of four" and
  "a request carrying 4 selected the fifth level". The codec treats B8 as `levelCount`
  (1..5) and requires `level-1 < B8`. With the captured `04 04` both readings give request
  level 3. If B8 is really count−1 and 5 levels exist, a mouse on level 5 (B9=05) would be
  refused by the driver (5−1=4 ≥ 4). Safest port: echo B8 unchanged, send B9−1, and refuse if
  B9−1 > 4 or B9 == 0 — or keep the codec's stricter `< B8` rule.
- Doc says writing 08/04/02 rate codes leaves the rate unchanged, but its own verified
  round-trip list shows `… 48 02 → status byte 13 = 02`. So 0x02 is *echoed* in status; whether
  the mouse actually runs at 500 Hz is unclear. The driver would then error on read
  ("Unknown polling code 0x2") — avoid writing 02/04/08.
- `A4TECH_POLLING_CODES` lists 125–2000 for "older Bloody"; the R36 path only uses 01/11.
- Doc block checksum is **[assumed]** from older lines, untested on R36.
- Only one unit, receiver path only; USB-cable mode untested (and triggers stream mode).

### C12. `src/bloody` (PIDs 0x1865 / 0x79EF, "Bloody W70 Max")
- They are **mice**: the codec calls itself the "A4Tech Bloody gaming mouse protocol", the
  names map both PIDs to "Bloody W70 Max" (a Bloody gaming mouse), DPI 100..10000 and a
  physical polling-rate switch. Not keyboards. No hardware capture or doc in the repo for them
  (only mocks; one test comment says W70 Max returns zeros for opcode 0x02).
- **Not the same protocol as the R36 driver**, though related (same report id 7, same `0x0D`
  byte positions: count−1 at frame byte 8, stage at 9, 40 40 at 10-11, code at 12, rate at 13):
  - matching: any collection with usagePage ≥ 0xFF00 declaring feature report 7
    (filter usagePage 0xFF00), no family check;
  - payload size taken from the HID descriptor (comment says 72-byte reports; default 63);
  - CPI code is a **different encoding**: `raw = 0x01 + 3x + 2y` (x = count of i<dpi/100 with
    i%3==1, y = dpi/100 − x − 1), not `floor((cpi+22)/44)-1`;
  - polling codes 01/02/04/08 (125–1000), no 2000;
  - reads via opcodes 0x02 (sens table query `02 00 2A 00 60`), 0x0E (polling), 0x05 (device
    status, DPI u16 LE), 0x11 (backlight);
  - writes include **flash programming**: 0x20 unlock/lock, 0x2F 32-byte chunk writes to
    sector 0xE000, magic commit, reset, then 0x0A save. Do not send any of these to an R36.

---------------------------------------------------------------------------------------------

## D. AULA SC590 Pro (VID 0xB6A4, page 0xFF01, feature report 6)

Files: `src/aula/sc590-pro.ts`, `src/drivers/aula/sc590-pro-hid.ts`, test
`src/drivers/aula/sc590-pro-hid.test.ts`. No doc and no capture folder in the repo; the
test's DPI block is labelled `CAPTURED_DPI`; sensor table comes from the vendor utility's
`DeviceFeature.ini`. Treat as code-derived, partially captured.

### D1. Matching
| Path | VID | PID |
|---|---|---|
| Wired USB | 0xB6A4 | 0x4000 |
| 2.4 GHz receiver | 0xB6A4 | 0x4001 |

`isSupported`: VID 0xB6A4 AND PID ∈ {0x4000, 0x4001} AND a **top-level** collection (not
recursive) with usagePage 0xFF01, usage 0x0001, declaring feature report id 6 whose items sum
to exactly 320 bits (`Σ reportSize·reportCount == 40*8`). WebHID filters
`{B6A4, 4000|4001, FF01, 1}`. PID 0x4002 is rejected. Registry score 9.
Note VID 0xB6A4 is also used by Amkette's Phantom Air Wireless (other protocol, not covered).

### D2. Transport
- Feature report id 6, **40 data bytes** (41 with id). Request layout (id excluded):
  ```
  [0] 00 [1] 00 [2] opcode [3] seq [4] 00 [5] 00 [6] 00 [7] len [8..8+len) data, rest 00
  ```
  `len` ≤ 32. `seq` = per-client counter, pre-incremented per report (reads and writes),
  `& 0xFF`, first = 1.
- Reply: GET feature 6 → 40 bytes, or 41 bytes with leading 0x06 (receiver in the mock;
  the decoder strips a leading 06 only when length is 41). The **first 8 bytes must equal the
  request header exactly** (opcode, seq, len); otherwise the reply is stale/invalid. Data =
  `reply[8 .. 8+len)`.
- Read timing: SET, wait **180 ms**, GET. Receiver (PID 4001): up to 3 attempts (each
  re-sent with a new seq); wired: 1 attempt.
- Write timing: SET, wait **240 ms**. No ack; verified by reading back.
- Serialised per client.

### D3. First read-only request (identify)
Opcode 0x81, len 3. First frame on a fresh client (seq 1):
```
WebHID data: 00 00 81 01 00 00 00 03 00×32        (hidapi: 06 00 00 81 01 00 00 00 03 00×32)
```
Reply (mock): wired `00 00 81 01 00 00 00 03 | 00 D6 08 | 00…`, receiver
`06 | 00 00 81 01 00 00 00 03 | 01 50 08 | 00…`. Data 3 bytes:
- byte 0: unknown (0 wired, 1 receiver in mock — maybe link type; not decoded);
- byte 1: battery = `byte1 & 0x7F`, valid if ≤ 100 else null (0xD6 → 86, 0x50 → 80). Bit 7
  not decoded (likely charging; batteryState stays "Unknown");
- byte 2: sensor chip id; **8 = PAW3311**, the only chip the driver supports for DPI.

### D4. Read settings
| Opcode | len | Data |
|---|---|---|
| 0x81 | 3 | status (D3) |
| 0x83 | 1 | polling code: 08=125, 04=250, 02=500, 01=1000 (else error) |
| 0x86 | 20 | DPI block (only read if chip == 8) |

DPI block (20 bytes):
| Off | Meaning |
|---|---|
| 0 | enable mask = 2^count − 1 (0x3F = 6 stages); count = log2(b0+1) must be integer ≥ 1 |
| 1 | active stage, **1-based** (must be 1..count) |
| 2..17 | 8 slots × u16 **little-endian** sensor code (only first `count` decoded) |
| 18..19 | unknown (captured `00 04`), preserved on write |

DPI from code: `dpi = (DPI_CODES_3311.indexOf(code) + 1) * step`; code must exist in the table
and result within limits, else error ("Unknown AULA SC590 Pro DPI value").
Stage index 5 (6th stage) uses step 200, range 200..20000; all other stages step 100,
range 100..12000. Table (`DPI_CODES_3311`, 120 entries, index i ↔ (i+1)·step):
```
  0,  2,  3,  4,  5,  6,  7,  9, 10, 11, 12, 13, 14, 16, 17, 18, 19, 20, 22, 23,
 24, 25, 26, 27, 29, 30, 31, 32, 33, 35, 37, 38, 39, 40, 41, 42, 44, 45, 46, 47,
 48, 50, 51, 52, 53, 54, 56, 57, 58, 59, 60, 62, 63, 64, 65, 66, 68, 69, 70, 71,
 72, 74, 75, 76, 77, 78, 80, 81, 82, 83, 84, 86, 87, 88, 89, 90, 92, 93, 94, 95,
 96, 98, 99,100,101,102,104,105,106,107,108,110,111,112,113,114,116,117,118,119,
120,122,123,124,125,126,128,129,130,131,132,134,135,136,137,138,140,141,142,143
```
Captured block `3F 03 09 00 12 00 26 00 45 00 4C 00 77 00 2F 00 8F 00 00 04` → 6 stages
[800, 1600, 3200, 5800, 6400, 20000], active index 2 (3200).
Not readable/available: LOD, debounce, sleep, angle snap etc. (not implemented at all).

### D5. Write settings
- Polling: read 0x83; if already equal, skip; else write opcode **0x03**, len 1, `[code]`;
  read 0x83 back and require equality.
- DPI (value or active stage): read 0x81 (chip must be 8), read 0x86 block, modify only the
  target field in a copy, skip if the target bytes already match, write opcode **0x06**,
  len 20, the full modified block; read 0x86 back and check **only** the edited bytes
  (other bytes may change, e.g. the user pressed the DPI button).
  - stage value: bytes `2+2·stage .. +2` ← u16 LE code `DPI_CODES_3311[dpi/step − 1]`.
  - active stage: byte 1 ← stage+1.
- No checksum, no separate save/apply command; persistence not documented.
- Worked example (wired, after readStatus used seq 1–3): setPollingRate(500) →
  read `00 00 83 04 00 00 00 01`, write `00 00 03 05 00 00 00 01 02 00×31`,
  read `00 00 83 06 00 00 00 01`.
  setDpi(3300) on the captured block (active stage 2) → write data = captured block with
  byte 6 = 0x27 (39): `3F 03 09 00 12 00 27 00 45 00 4C 00 77 00 2F 00 8F 00 00 04`.

### D6. Limits
4 polling rates 125–1000. Stage count fixed (not editable). Stages 0–4 and 6–7: 100..12000
step 100. Stage index 5: 200..20000 step 200 (comment: "only slot 6 has confirmed doubled
screen readings; verify other firmware before generalizing"). DPI options list:
100..12000 by 100, then 12200..20000 by 200. Other chips → settings not ready, DPI writes refused.

### D7. Battery
Status byte 1 & 0x7F (≤ 100), on both wired and receiver. State unknown (bit 7 undecoded).

### D8. Dangerous
- Writing a DPI block decoded with an unknown code (the driver refuses: unknown code ⇒ read fails ⇒ no write).
- Writing 0x06 on a non-3311 chip (driver checks chip==8 first).
- Unknown opcodes; changing block bytes 0, 18, 19.

### D9. Not ported
Buttons, macros, lighting, LOD, sleep, debounce — none exist in this codec.

### D10. Test vectors (`src/drivers/aula/sc590-pro-hid.test.ts`)
- `:6` — `CAPTURED_DPI = 3F 03 09 00 12 00 26 00 45 00 4C 00 77 00 2F 00 8F 00 00 04`.
- `:33-46` — header assertion `[00,00,cmd,seq(=n+1),00,00,00,len]`, data length 40, report id 6.
- `:102-137` — wired: battery 86, stages [800,1600,3200,5800,6400,20000]; setPollingRate(500) → code 2; setDpi(3300) → byte 6 = 39; active stage 1 → byte 1 = 2; stage 5 = 7600 → byte 12 = 0x2D; 8600 → 0x33; 8500 (odd 100 on stage 5) / 12200 on stage 0 / stage 6 (not present) / 20200 rejected.
- `:72-100` — receiver: 41-byte replies with leading 06, battery 80, retry on a dropped DPI reply (commands `81 83 86 86`), stale seq → "Unexpected AULA"; 3 attempts per read on receiver.
- `:167-183` — block `3F 01 06 00 09 00 12 00 1B 00 26 00 33 00` → [600,800,1600,2400,3200,8600].
- `:185-204` — stage 5 code 120 (→20200) is rejected (settings not ready, no 0x06 written); 119 → 20000.

### D11. Unproven
- No hardware doc; status byte 0 and bit 7 of byte 1 undecoded; block bytes 18-19 unknown.
- The stage-5 double-step rule is an explicit shortcut, verified only on one firmware.
- Whether writes persist across power cycles is not stated.
- Receiver reply length (41 incl. id) vs wired (40) comes from the mock; a port should accept
  both as the decoder does.

