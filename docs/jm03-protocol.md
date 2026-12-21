# CompX JM03 / OemDrv on VID 0x25A7: Redragon M719 PRO, M991, M913, AQIRYS Polaris

> Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253. The wire facts below were re-derived from that code and its docs/tests; nothing here was measured on hardware by Wispmouse unless a line says so.

## What Wispmouse does with it

`driver/jm03.rs`. M719 PRO (FA7E / FAB0), M991 (FA07 / FA08) and Polaris (FA0F / FA0B / FA0C): handshake identify (challenge `17 2a 3d 50`, OEM key 05 / 07), receiver connect-status check, then EEPROM reads and writes (DPI stage records, active stage, polling, Polaris lift-off) with read-back. The M913 (told by name) is detected only: its DPI hi byte and "commit" packet are unproven. Opcode 0x09 (factory reset on the wire) and everything but the listed EEPROM ranges are not whitelisted. No family detection: FA7B / FA7C belong to the Inno X1 / Rexus protocol.

## Sources (OpenMouse mouse-protocol, AGPL-3.0, commit 7f0c253)

`src/redragon/m719-pro.ts`, `src/redragon/m991.ts`, `src/redragon/polaris.ts`, `src/drivers/redragon/m719-pro-hid.ts`.

---

## Protocol notes

Source: OpenMouse `mouse-protocol` @ 7f0c253 (AGPL-3.0). Everything below is from
`src/redragon/{m719-pro,m991,polaris,m913-macros}.ts`, `src/drivers/redragon/m719-pro-hid.ts`,
`src/drivers/redragon/{m719-pro,polaris}.test.ts`, `captures/redragon-m991/memory-dump.hex`,
`docs/redragon-m991-testing.md`, `docs/aqirys-polaris.md`. All hex. "payload" = the 16 bytes
after the report id; "wire" = 17 bytes incl. report id.

One client (`RedragonM719ProHidClient`) serves all four models; a per-model table changes only
handshake key, DPI codec, stage count, LOD support, lighting zones, buttons.

---

## 0. Is this the same as the "generic CompX" protocol?

- **Not** the `src/compx/codec.ts` protocol. That one (WLMouse / Lamzu / newer CompX) is 64-byte
  packets on report id 0, header `[status, ?, target, length, page, command]`, statuses
  `a0 pending / a1 ok / a2 unsupported / a3 busy`. Totally different framing.
- **It is** the older CompX **JM03 / "OemDrv.exe"** family: feature report 0x08 (16 B) out, input
  report 0x09 in, `0x55` checksum, commands `01 handshake, 03 online, 04 battery, 07 write, 08 read`,
  flash map `0x0000 polling, 0x0004 active stage, 0x000a LOD, 0x000c DPI records`. OpenMouse's
  `PulsarAresonHidClient` (25A7:**FA7B** cable / **FA7C** receiver: Pulsar X2 gen1, Fallen Pantera
  Pro, Lamzu Atlantis OG, ARDOR Ulta) speaks this same family (`src/pulsar/index.ts`:
  `encryptionData 0x01, deviceOnline 0x03, batteryLevel 0x04, writeFlashData 0x07, readFlashData 0x08`,
  `pulsarPacketChecksum = 0x55 - (reportId + sum)`), but uses the 0x01 reply as CID/MID identification
  (`reply[9]`=CID, `reply[10]`=MID) instead of verifying a key, and has extra flash records
  (debounce 0xa9, motion sync 0xab, sleep 0xad, angle snap 0xaf, ripple 0xb1, …) that the Redragon
  client does NOT use. (I could not check your app's claim that FA7B/FA7C is on usage page FF04;
  OpenMouse's FA7B/FA7C matcher checks only feature report 8 + input report 9, no usage page.)
- **How OpenMouse keeps them apart**: purely by **PID**. Registry `DEVICE_DRIVERS.find(supports)`
  (first match wins, `registry.ts:363`); the Redragon entry (`registry.ts:168`) is disjoint from
  Pulsar-Areson (FA7B/FA7C) and Attack Shark (usage page 0xFFFF) by product id. `supportScore` only
  ranks the several HID interfaces of the same device. M913 vs M991 share PIDs → product-name rule.

---

## 1. Device matching

VID `0x25A7` for all.

| PID | model | link | `verified` flag | notes |
|---|---|---|---|---|
| `FA7E` | Redragon M719RGB-PRO (Invader Pro) | 2.4 G receiver | **true** | PAW3325 |
| `FAB0` | Redragon M719RGB-PRO | cable | **true** | |
| `FA07` | Redragon **M991** (default) or **M913 Impact Elite** | receiver | false / false | name decides, see below |
| `FA08` | Redragon M991 / M913 | cable | false / false | FA08 never seen on hardware |
| `FA0F` | AQIRYS Polaris | receiver ("2.4G Wireless Receiver") | not claimed | read+write over receiver done by owner script, see §11 |
| `FA0B` | AQIRYS Polaris (alt receiver, Cfg.ini `PID2`) | receiver | not claimed | never seen on hardware |
| `FA0C` | AQIRYS Polaris ("AQIRYS POLARIS Gaming Mouse") | cable | not claimed | USBPcap source |

Wired PID per model (`isWireless = pid != wiredPid`): M719 `FAB0`, M991/M913 `FA08`, Polaris `FA0C`.

**Model selection** (`compxModel`, m719-pro-hid.ts:197-217), in order:
1. PID `FA07`/`FA08`: if `productName.toLowerCase()` contains `"m913"` or `"impact elite"` → **M913**,
   else (incl. empty/absent name, e.g. "Compx 2.4G Wireless Receiver") → **M991**.
2. PID in {FA0F, FA0B, FA0C} → Polaris.
3. PID in {FA7E, FAB0} → M719.

**Collections** (two top-level vendor collections; on Windows they are two separate HID paths on the
same USB interface — M991 was read on Linux hidraw **interface 1 / MI_01**):
- Command: usage page `0xFF02`, usage `0x0002`, **feature report 0x08** (16 B payload).
- Response/notify: usage page `0xFF01`, usage `0x0001`, **input report 0x09** (16 B payload),
  plus input report 0x0A (notify) in the fake device.
  **Polaris' real descriptor reports usage `0` on the FF01 collection** (polaris.test.ts:158) —
  match on usage page, not usage.
- `hasCommandChannel(dev)` = any collection (recursive) has feature report id 8 **or** usage page FF02.
- `hasResponseChannel(dev)` = any collection has input report id 9 **or** usage page FF01.
- `isSupported` = VID 25A7 && model found && (command || response channel).
- `supportScore` = 0 if unsupported, else `2 + (cmd?12:0) + (resp?8:0) + (pid==wiredPid?2:0)`.
- If one handle has both channels, use it; else pair siblings with same VID+PID (prefer same
  productName); >1 candidate for a channel → refuse ("ambiguous").
- WebHID request filters: for every PID, `{vid, pid, usagePage FF02, usage 2}` and `{…, FF01, usage 1}`.

---

## 2. Transport

- **Host → device: SET_FEATURE report 0x08**, 16-byte payload (17 on wire with id). Never output reports.
- **Device → host: INPUT report 0x09**, 16-byte payload (17 with id), read from the FF01 collection.
  (Client also accepts a reply arriving as report 0x08.)
- No GET_FEATURE is used.
- Payload layout (both directions):

| byte | meaning |
|---|---|
| 0 | command |
| 1 | sub-command (host: 0) / status (device: `00` ok, `01` busy on write) |
| 2 | address high (**big-endian** 16-bit EEPROM address) |
| 3 | address low |
| 4 | data length (0..10) |
| 5..14 | data (max **10** bytes), zero padded |
| 15 | packet checksum |

- **Packet checksum**: `payload[15] = (0x55 - ((reportId + sum(payload[0..14])) & 0xff)) & 0xff`,
  reportId = `0x08` for host packets, `0x09` for replies. I.e. all 17 wire bytes sum to `0x55` mod 256.
  ```ts
  let sum = reportId & 0xff;
  for (i = 0; i < 15; i++) sum = (sum + payload[i]) & 0xff;
  return (0x55 - sum) & 0xff;
  ```
- **Reply matching** (onInputReport, m719-pro-hid.ts:437-476): ignore unless report id 0x09/0x08;
  drop if packet checksum (with that report id) is wrong; require `payload[0] == sent command`; for
  `07`/`08` also require `(payload[2]<<8 | payload[3]) == sent address`. Anything with report id
  0x0A, or report 0x09 with `payload[0]==0x0A`, is a hardware notification (§4.7), not a reply.
- One request in flight; a new request cancels the old waiter. Timeout **900 ms** per command.
- Writes: on reply status `01` (busy) retry, up to **4** attempts, sleeping `15 ms × (attempt+1)`;
  any other non-zero status = fail. After each write chunk sleep **15 ms** if wireless, or if more
  chunks follow.
- Reads/writes longer than 10 bytes are split into ≤10-byte chunks at `addr + offset`.
- **Wireless**: before every operation send `03` GetConnectStatus; if offline → stop with
  "mouse off or asleep" (don't send anything else). Wired: skip `03`.
- **Handshake once per session** (after open/after factory reset): `01` challenge; if the reply
  verifies, send `02 [01]` (driver online) **without waiting** for a reply. Failure of `01` is
  swallowed (handshake marked done anyway); EEPROM commands work regardless.

---

## 3. First read-only request on connect (identify)

Client order: wireless → `03` first, then `01`; wired → `01` first.

**3a. GetConnectStatus (`03`)** — receiver only
- wire: `08 03 00 00 00 00 00 00 00 00 00 00 00 00 00 00 4a` (captured, polaris.test.ts:40)
- reply (M991 receiver, captured): `09 | 03 00 00 00 01 01 00 00 00 00 00 00 00 00 00 47`
- decode: require `p[0]==03 && p[1]==00`; if `p[4]==01` → online = `p[5]!=0`; else online =
  `p[5]!=0 || p[4]!=0`.

**3b. Handshake (`01`)** — best read-only identity check (proves the protocol and the OEM key)
- client's fixed challenge `17 2a 3d 50`:
  wire `08 01 00 00 00 04 17 2a 3d 50 00 00 00 00 00 00 7a`
- response formula (key `k` = **0x05 Redragon M719/M991/M913**, **0x07 Polaris**):
  ```
  e0 = (k + r1 + r0) & ff
  e1 = (r2 + (r1<<1 & ff)) & ff
  e2 = (r3 + (r2*3 & ff)) & ff
  e3 = (r0 + (r3<<2 & ff)) & ff
  ```
- reply valid iff `p[0]==01 && p[1]==00 && p[5..8]==e0..e3` (p[4] = 04).
- M991 receiver captured: `09 | 01 00 00 00 04 46 91 07 57 00 00 00 00 00 00 12`.
  Polaris with same challenge would answer `48 91 07 57`, chk `10`.
- Polaris answers CID/MID 0/0 (p[9], p[10]) → identify model by PID, not by reply.
- If verified: send `02` driver online, wire `08 02 00 00 00 01 01 00 00 00 00 00 00 00 00 00 49`
  (captured). Not EEPROM, but it is a state notice; never send `02 [00]` (OpenMouse never does).

Safe read-only probe set used on real M991 hardware: `01`, `03`, `04`, `08` only.

---

## 4. Read settings

### 4.1 ReadEeprom (`08`)
- request: `[08, 00, addrHi, addrLo, len(1..10), 0…, chk]`.
  e.g. read 10 @0x0000: wire `08 08 00 00 00 0a 00 … 00 3b` (captured polaris.test.ts:41);
  read 2 @0x0000: `08 08 00 00 00 02 00 … 00 43`.
- reply: `[08, 00, addrHi, addrLo, len, data[len], 0…, chk]` on report 09.
  Valid iff `p[0]==08, p[1]==00, p[2..3]==addr, p[4] >= len`. Data = `p[5..5+len)`.
- (Code comment claims M913 reads have an extra zero byte; the actual `encodeM913ReadEeprom` is
  byte-identical to the normal one. Treat them as identical.)

### 4.2 EEPROM map (all models unless noted). Every record carries its own data checksum
(record bytes sum to `0x55`); 2-byte "scalar" = `[v, (0x55 - v) & ff]`.

| addr | len | content |
|---|---|---|
| `0x0000` | 2 | polling scalar: `01`=1000, `02`=500, `04`=250, `08`=125 Hz (code = 1000/Hz). Unknown → treat as 1000 |
| `0x0002` | 2 | enabled DPI stage count scalar (1..5; Polaris 1..7). Bad checksum → error |
| `0x0004` | 2 | active stage index scalar, 0-based; client uses `v & 0x0f`, clamps to maxStages-1, then to count-1 |
| `0x0006`, `0x0008` | 2 each | `00 55` on M991/Polaris, unknown |
| `0x000a` | 2 | **Polaris: lift-off scalar `01`=1 mm, `02`=2 mm.** M991 dump has `02 53` here, meaning unconfirmed → not exposed on M719/M991/M913 |
| `0x000c` | 4×N | DPI stage records `[xCode, yCode, hiByte, chk]`; memory holds 8, used: 5 (Polaris 7) |
| `0x002c` | 4×N | stage colour records `[r, g, b, chk]` (8 in memory) |
| `0x004c` | 2 or 6 | DPI-indicator LED (M719/M991 only): off `00 55`; steady/breathing `[m, 55-m, ff, 56, stage, 55-stage]`, m=1 steady, 2 breathing |
| `0x0050..0x005f` | | valid checksummed records, meaning unknown on M719/M991/Polaris; **M913 lighting lives here** (0x54/0x58/0x5c, §9) |
| `0x0060` | 16×4 | button matrix, slot n at `0x60 + 4n`, `[b0,b1,b2,chk]` |
| `0x00a0` | 7 | main RGB (M719/M991/Polaris) `[effect, r, g, b, speed, bright, chk]` |
| `0x0100 + slot*0x20` | 32 | extended key-combo / multimedia payload for slot type `05` |
| `0x0300 + slot*0x180` | 0x180 | macros |

Client read order in `readStatus` (each a separate `08` exchange):
`0x0000 len2`, `0x0002 len2`, `0x0004 len2`, stage records `0x000c` in reads of 8 bytes
(5 stages → 8,8,4; Polaris 7 → 8,8,8,4), colours `0x002c` same, `0x000a len2` (Polaris only),
`0x004c len6` (failure tolerated → unknown), buttons, RGB `0x00a0 len7` (M913: `0x54 len8`,
`0x58 len2`, `0x5c len1`), then battery `04`.

### 4.3 DPI stages
- Count/active: see map. Active DPI = `stages[min(active, count-1)]`. Only first `count` stages shown.
- **X/Y**: two code bytes exist; OpenMouse always writes X=Y and decodes **X only** (`bytes[0]`).
- Encodings differ per model:

**M719RGB-PRO (PAW3325)**: 200..10000. Options: 200..5000 step 100, then 5200..10000 step 200.
Table (DPI 200,300,…,5000, 49 entries) → codes:
```
04 06 08 0b 0d 0f 12 14 16 19  1b 1d 20 22 24 27 29 2b 2e 30
32 34 37 39 3b 3e 40 42 45 47  49 4c 4e 50 53 55 57 5a 5c 5e
61 63 65 68 6a 6c 6f 71 73
```
- dpi ≤ 5000: `code = table[dpi]`, hi = 0. dpi > 5000: `code = table[dpi/2]`, hi = 1.
- decode: nearest table code to `bytes[0]` → DPI, ×2 if `bytes[2] != 0`.
- e.g. 800 → `12 12 00 31`; 5200 → `3b 3b 01 de`.

**M991 (PAW3370)**: 100..19000 (vendor min 100). 289 options.
```ts
snapped = dpi<=10000 ? round(dpi/50)*50 : round(dpi/100)*100   // after clamp 100..19000
hi   = snapped > 10000 ? 1 : 0
code = snapped / (hi ? 100 : 50) - 1
chk  = (0x55 - ((code + code + hi) & 0xff)) & 0xff
decode: (bytes[0] + 1) * (bytes[2] != 0 ? 100 : 50)
```
e.g. 1000 → `13 13 00 2f`, 10000 → `c7 c7 00 c7`, 10100 → `64 64 01 8c`, 19000 → `bd bd 01 da`.

**M913 & Polaris ("M913 sensor table")** — lookup, nearest DPI, 100..16000:
```
100:00 200:02 300:03 400:04 500:05 600:06 700:07 800:09 900:0a 1000:0b
1100:0c 1200:0d 1300:0e 1400:10 1500:11 1600:12 1700:13 1800:14 1900:16 2000:17
2100:18 2200:19 2300:1a 2400:1b 2500:1d 2600:1e 2700:1f 2800:20 2900:21 3000:23
3200:26 3600:2a 4000:2f 4800:39 5000:3b 5500:41 6000:47 6400:4c 6600:4f 7000:53
7200:56 7300:57 7400:58 7500:59 8000:5f 8500:65 9000:6b 9600:73 10000:77 11000:83
12000:8f 13000:9b 14000:a7 15000:b3 16000:bd
```
- **M913** encode: `hi = dpi > 5000 ? 1 : 0`, `chk = 55 - code - code - hi`.
- **Polaris** encode: **hi always 0**, `chk = (0x55 - 2*code) & ff` (proven by vendor tool: 6000 → `47 47 00 c7`).
- decode (both): nearest table code to `bytes[0]`, hiByte ignored.
- Nearest-DPI snapping picks the closest table value (ties keep the first/lower).

### 4.4 Polling
All four models: 125 / 250 / 500 / 1000 Hz only (`maxPollingRate 1000`). No 2K/4K/8K exists here.

### 4.5 LOD
Only Polaris (`0x000a`, 1 mm / 2 mm; OpenMouse labels them "Medium"/"High"). No "Low".

### 4.6 Not present in this protocol/client
Debounce, motion sync, angle snap, ripple, sleep timer: **not implemented for any of these four
models** (they exist only in the Pulsar JM03 flash map at 0xa9+, unverified here — do not write).

### 4.7 Hardware notifications (unsolicited)
- report 0x09 with `p[0]==0a`: flags `p[5]`, dpi `p[6]`, profile `p[7]`.
- report 0x0A: flags `p[4]`, dpi `p[5]`, profile `p[6]`.
- flags bit0 → active stage = `dpi & 0x0f`; bit1 → profile = `(profile & 0x0f) + 1`.
  OpenMouse just triggers a re-read. Polaris DPI button produced a `0x0a` event (`01 01 61` in the doc).

---

## 5. Write settings

### 5.1 WriteEeprom (`07`)
- request: `[07, 00, addrHi, addrLo, len(1..10), data…, 0…, chk]`.
- reply: `p[0]==07`; `p[1]` `00`=ack, `01`=busy (retry), else error. Polaris echoes the data in `p[5..]`.
- Writes go straight to EEPROM and **persist** (no separate save/apply for M719/M991/Polaris).
  Vendor sequence (Polaris): `03` ready check → `07` write → `08` read-back.
- OpenMouse always **reads back and compares** after every write, and errors if different.
- Because every record already sums to 0x55, a record write's packet checksum is
  `(0x100 - (0x0f + addrHi + addrLo + len)) & 0xff`.

**Worked example (captured, polaris.test.ts:42)** — polling 1000 → 500 Hz:
`08 07 00 00 00 02 02 53 00 00 00 00 00 00 00 00 ef`
sum without chk = 08+07+00+00+02+02+53 = 0x66; 0x55 − 0x66 = −0x11 → **0xef**.

Exact settings frames (wire, 17 B):

| action | frame |
|---|---|
| polling 1000 | `08 07 00 00 00 02 01 54 00 00 00 00 00 00 00 00 ef` |
| polling 500 | `08 07 00 00 00 02 02 53 00 00 00 00 00 00 00 00 ef` |
| stage count n @0x0002 | `08 07 00 00 02 02 nn (55-nn) 0… ed` |
| active stage s @0x0004 | `08 07 00 00 04 02 ss (55-ss) 0… eb` |
| DPI stage i @0x000c+4i | `08 07 00 00 (0c+4i) 04 c c h k 0… chk` e.g. M991 1000 @stage0: `08 07 00 00 0c 04 13 13 00 2f 00 00 00 00 00 00 e1` |
| stage colour i @0x002c+4i | `08 07 00 00 (2c+4i) 04 r g b (55-r-g-b)…` |
| Polaris LOD @0x000a | data `01 54` (1 mm) / `02 53` (2 mm), chk `e5` |
| button slot n | `08 07 00 00 (60+4n) 04 b0 b1 b2 chk …` captured Forward→Middle: `08 07 00 00 70 04 01 04 00 50 00 00 00 00 00 00 7d` |

(Any valid 2-byte record at address A gives chk = `(0x100 - (0x11 + A)) & 0xff`; at 0x0000 that is
always `ef`, whatever the rate.)

### 5.2 Ordering rules (client)
- Set DPI of active stage: read `0x0004` → write that stage record → read back 4 bytes; require exact
  bytes + valid record checksum + decoded == target.
- Set active stage: read `0x0002`; refuse if stage ≥ count; write `0x0004`; read back.
- Set stage count: read `0x0004`; if active ≥ new count, first write active = count−1 and verify;
  then write `0x0002`; read back.
- Polling: write `0x0000`, read back 2 bytes, compare.
- **M913 only**: after every write the client sends packet `[04 00 00 … 00 chk]` (wire
  `08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49`) **twice**, 15 ms apart, no reply wait,
  calling it the "OEM commit". Note those are exactly the GetBattery bytes — unproven (§11).

---

## 6. Per-model limits

| | M719RGB-PRO | M991 | M913 Impact Elite | Polaris |
|---|---|---|---|---|
| sensor | PAW3325 | PAW3370 | unknown | PAW3335 |
| DPI | 200–10000 (100 to 5000, 200 above) | 100–19000 (50 to 10000, 100 above) | 100–16000 (table) | 100–16000 (table, hi=0) |
| stages | 5 | 5 (memory 8) | 5 | **7** (Cfg DM=7) |
| polling | 125/250/500/1000 | same | same | same |
| handshake key | 05 | 05 | 05 | **07** |
| LOD | – | – | – | 1/2 mm @0x000a |
| lighting | 0x00a0 + DPI LED 0x004c | same | 0x54/0x58/0x5c | 0x00a0 only |
| buttons | 8 | 9 | 16 | 7 |
| factory reset exposed | no | no | no | yes (`09`) |

Defaults the client uses if absent: stages 800/1600/2400/3200/4800.

---

## 7. Battery (`04`)
- request wire: `08 04 00 00 00 00 00 00 00 00 00 00 00 00 00 00 49`.
- reply: `[04, 00, 00, 00, len, level, charging, …, chk]`.
  - `level = p[5] & 0x7f`, 0..10 in **10 % steps** (percent = level×10); bit7 of p[5] or `p[6]!=0`
    = charging. Level > 10 → unknown (vendor tools drop it). All-zero (level 0, p[6] 0, len 0) → unknown.
- captured M991 receiver: `09 | 04 00 00 00 02 07 00 00 00 00 00 00 00 00 00 3f` → 70 %, not charging.
  Polaris receiver: `06 00` → 60 %.
- Wired: OpenMouse reports state "Charging" (or "Full" at 100) regardless.
- Only read after connect status says online (wireless).

---

## 8. Dangerous / avoid

- **`09`** ("commit" in the shared constant table) = **Restore factory defaults** on the wire
  (captured on Polaris cable: bare `09`, echoed). Do **not** send it as a "save". Resets all onboard
  settings. OpenMouse only offers it for Polaris.
- `02 [00]` (driver offline) — never sent; leave alone.
- Unknown opcodes (`05`, `06`, `0b+`) — never sent by OpenMouse.
- Writes outside the known records (0x0006/0x0008, 0x0050-0x005f on non-M913, 0x00a7+, 0x0100+
  combos, 0x0300+ macros) — unknown or feature-specific; don't.
- Writing stage count > model max, or a stage record with a bad checksum.
- Remapping slot 0 (left click) away from left click — client refuses ("Keep Left click").
- No firmware-update, pairing or 8K command exists in this protocol/client (M991 Cfg `ShowFWUpdate=0`).

---

## 9. Not ported (mention only)
- Buttons: matrix at 0x0060 (types `01` mouse, `02` DPI, `04` fire, `05` combo→0x0100+slot*0x20,
  `06` macro, `07` polling switch, `08` RGB toggle, `09` profile switch).
- Macros: 0x0300 + slot×0x180 (M913 codec `m913-macros.ts`).
- Lighting: M719/M991/Polaris `0x00a0` `[effect(00 neon,01 breathing,02 steady,04 off), r,g,b, speed LUT, brightness LUT, chk]`;
  DPI-indicator 0x004c; M913: `0x54 [r,g,b,chk,mode(1 static,2 breathing,3 neon),chk,bright,chk]`,
  off flag `0x58 [00 55]`, speed `0x5c [1..5, chk]`. Stage colours 0x002c.

---

## 10. Test vectors

1. **Handshake key 05** — `src/drivers/redragon/m719-pro.test.ts:94-116`: challenge `10 20 30 40` →
   `35 70 d0 10`; reply validated at `p[5..8]` of `[09, 01, 00, …]`.
2. **Handshake key 07 + captured packets** — `src/drivers/redragon/polaris.test.ts:37-46, 63-81`:
   host `08 01 00 00 00 04 0f 48 24 36 00…00 97`, reply `09 01 00 00 00 04 5e b4 a2 e7 00…00 ac`;
   verifies with key 07, fails with key 05.
3. **Polling write + read frames** — `polaris.test.ts:41-42`:
   `08 08 00 00 00 0a 00…00 3b` (read 10 @0); `08 07 00 00 00 02 02 53 00…00 ef` (500 Hz).
4. **M991 DPI records + battery reply** — `m719-pro.test.ts:804-826`: 100→`01 01 00 53`,
   1000→`13 13 00 2f`, 10000→`c7 c7 00 c7`, 10100→`64 64 01 8c`, 19000→`bd bd 01 da`,
   `[17 17 00 27]`→1200; battery payload `04 00 00 00 02 07 0…0 3f` (report 9) → 70 %.
5. **Polaris DPI with hiByte 0** — `polaris.test.ts:107-126`: `04 04 00 4d`=400, `09 09 00 43`=800,
   `12 12 00 31`=1600, `26 26 00 09`=3200, `5f 5f 00 97`=8000, `77 77 00 67`=10000, `bd bd 00 db`=16000;
   1000→`0b 0b 00 3f`; 6000→`47 47 00 c7`.
6. **Checksums / scalars / LOD** — `m719-pro.test.ts:73-92` (`0x55-(08+04+02)`, scalar 2 → `02 53`,
   data checksum `[01]`→`54`); `polaris.test.ts:264-271` LOD High → `02 53`, Medium → `01 54` @0x000a.

Full Polaris start-up EEPROM image 0x0000-0x00a6: `polaris.test.ts:49-61` (good fixture for a parser).

---

## 11. Capture agreement / disagreements / unproven

Agreement:
- M991 receiver dump (`captures/redragon-m991/memory-dump.hex`, hidraw MI_01, read-only): handshake
  key 05, connect, battery, polling `08 4d`=125 Hz, count `01 54`, active `00 55`, stage records
  `17 17 00 27`(1200) `13 13 00 2f`(1000) `4f 4f 00 b7`(4000) `9f 9f 00 17`(8000) `bd bd 01 da`(19000),
  buttons, RGB `00 ff 00 00 2d ff 2a`. All match the codecs.
- Polaris USBPcap (cable) + owner receiver reads/writes: packet checksum, key 07, every EEPROM record
  checksum, M913 DPI table with hi=0, LOD, RGB, Forward button, Restore `09`. Receiver writes
  (unused stage 0x0020 and RGB 0x00a0) echoed, read back equal, memory restored byte-identical.

Disagreements / caveats:
- **M913 hiByte**: M913 encoder writes hi=1 above 5000; Polaris (same table) proves the vendor tool
  writes hi=0. M913 has no capture — its hi=1 rule is unproven and possibly wrong.
- **M913 "commit" = `04` twice**: identical to GetBattery; no capture supports it. Polaris/M991 show
  writes persist without any commit. Treat as dubious.
- **M913 read "extra zero byte"** comment vs code: code is identical to the normal read.
- **Battery comment** in client says M719 reports a direct percentage, but the shared decoder caps
  the level at 10 and multiplies by 10 for all models — follow the decoder (vendor tool behaviour).
- `0x000a` on M991 reads `02 53` (would be 2 mm LOD by Polaris semantics) — not confirmed for Redragon.
- `0x0050-0x005f` on M991 and Polaris hold `03 52 00 55 | ff 00 ff 57 | 03 52 80 d5 | 03 52 00 55`,
  which fits the M913 lighting layout (0x54 colour ff00ff, 0x58 mode 3, 0x5c speed 3) — meaning unproven.

Unproven:
- M991 write path never run on hardware; M991 cable FA08 never seen. M913 entirely unverified
  (`verified: false`). Polaris `verified` not claimed; FA0B never seen; Polaris DPI-write packets
  not captured (only stored results). M719 FA7E/FAB0 are the only `verified: true` PIDs (no capture
  file in repo for M719 itself).
- Descriptor of Polaris FF01 collection not dumped (usage reported 0).

