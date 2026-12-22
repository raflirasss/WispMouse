# SinoWealth (VID 0x258A): M690 PRO, Kilonova, AULA SC380 / LEOBOG GM3 / Royal Kludge M30

> Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253. The wire facts below were re-derived from that code and its docs/tests; nothing here was measured on hardware by Wispmouse unless a line says so.

## What Wispmouse does with it

`driver/sinowealth.rs`. Two protocols: the bank framing (258A:002E cable / 002F receiver, page 0xFF00: Redragon M690 PRO, Cosmic Byte Kilonova, told apart by settings-bank byte 9 = 0x13 / 0x11) and sinowealth-520 (258A:0136 / 0138, page 0xFF02: AULA SC380 Pro receiver only, LEOBOG GM3, Royal Kludge M30, told apart by the signature read `05 01`, model byte 0x2E / 0x22 / 0x26). Settable: DPI, polling, active stage (and GM3 debounce) with read-back; the Kilonova refuses any byte outside 0x0A / 0x0B / 0x0D..0x18; the receiver write is refused when `05 80` says the mouse is off. Macro commands 0x30 / 0x31, the 520 button table `01 00`, macros `03 00` and the clock `0B 00` are not whitelisted. An unlisted PID of 258A:0136/0138-family answering the signature with an unknown model gets basic caps.

## Sources (OpenMouse mouse-protocol, AGPL-3.0, commit 7f0c253)

`src/sinowealth/index.ts`, `src/redragon/m690-pro.ts`, `src/drivers/redragon/m690-pro-hid.ts`, `src/aula/index.ts`, `src/leobog/index.ts`, `src/leobog/onboard.ts`, `src/drivers/sinowealth-520/hid.ts`, `src/drivers/aula/hid.ts`, `src/drivers/leobog/hid.ts`, `src/drivers/royal-kludge/m30-hid.ts`.

---

## Protocol notes

Source: OpenMouse `mouse-protocol` (AGPL-3.0) at commit 7f0c253, read-only clone at
`<OpenMouse clone>`.
All paths below are relative to that repo. Offsets are 0-based. "With id" means the
report-id byte sits at index 0. All multi-byte values are little-endian unless stated.

There are two unrelated protocols on VID 0x258A:

| | (a) "bank framing" | (b) "sinowealth-520" |
|---|---|---|
| Models | Redragon M690 PRO, Cosmic Byte Kilonova 3335IC | AULA SC380 Pro, LEOBOG GM3, Royal Kludge M30 |
| PIDs | 0x002E (cable), 0x002F (2.4 GHz receiver) | 0x0136 (cable), 0x0138 (receiver) |
| Usage page / usage | 0xFF00 / 0x01 | 0xFF02 / 0x02 |
| Reports | feature 5 (7 B command), feature 8 (519 B block), input 7 (events) | feature 9 (519 B), request and reply |
| Checksum | none (length byte instead) | 8-bit additive at byte 1 |
| Model told apart by | byte 9 of settings bank (0x13 / 0x11); ASCII identify on report 5 | 6-byte signature, command 0x05 arg 0x01; last byte 0x2E / 0x22 / 0x26 |

---------------------------------------------------------------------------------

## A. Bank framing (usage page 0xFF00): Redragon M690 PRO and Cosmic Byte Kilonova 3335IC

Files: `src/redragon/m690-pro.ts` (codec), `src/sinowealth/index.ts` (shared framing + Kilonova
codec), `src/drivers/redragon/m690-pro-hid.ts` (client for both), tests
`src/drivers/redragon/m690-pro.test.ts`, `src/sinowealth/index.test.ts`, docs
`docs/redragon-m690-pro-testing.md`, `docs/kilonova-3335ic.md`, captures
`captures/redragon-m690-pro/*`, `captures/cosmic-byte-kilonova-3335ic/probes-receiver.hex`.
Same framing as libratbag `driver-sinowealth.c` (MIT) but with report 8 instead of its 4/6.

### A1. Device matching

- VID `0x258A`.
- PIDs (`REDRAGON_M690_PRO_PRODUCTS`, m690-pro.ts:43-58):
  - `0x002E` "M690 PRO", Wired, configCommand `0x11`, buttonsCommand `0x12`, `verified: true`
  - `0x002F` "M690 PRO", Wireless, configCommand `0x21`, buttonsCommand `0x22`, `verified: true`
  - The Kilonova 3335IC dongle also enumerates as `0x002F` (generic "SINOWEALTH 2.4G Wireless
    Receiver" id). Its cable PID is unknown (doc). No `verified` flag exists for the Kilonova; the
    capture session was read-only and its writes were "confirmed working on the contributor's own
    Kilonova (PR #249)" (docs/kilonova-3335ic.md), receiver only.
- `isSupported` (m690-pro-hid.ts:172-177 + `hasVendorReports` :90-98):
  ```ts
  if (device.vendorId !== 0x258a) return false;
  if (!PRODUCTS.has(device.productId)) return false;          // 0x002e or 0x002f
  const reports = hasVendorReports(device.collections);        // recursive incl. children
  return reports.has(8) && reports.has(5);
  // hasVendorReports: for every collection with usagePage==0xff00 && usage==0x01,
  // add each featureReports[].reportId; recurse into children.
  ```
  i.e. the union of feature report ids over ALL 0xFF00:0x01 collections must contain both 5 and 8.
- Interface 1 descriptor (captures/redragon-m690-pro/report-descriptors.hex, identical on fw 2.95,
  2.97 and the receiver; Kilonova doc says byte-identical vendor collections) has FOUR separate
  top-level application collections on interface 1 after keyboard (report 1) and consumer
  (report 2):
  1. `06 00 ff 09 01 a1 01 85 08 ... 75 08 96 07 02 b1 02 c0` -> 0xFF00:0x01, feature report 8, 519 bytes
  2. `06 00 ff 09 01 a1 01 85 07 ... 95 07 81 00 c0` -> 0xFF00:0x01, input report 7, 7 bytes
  3. `06 00 ff 09 01 a1 01 85 05 ... 95 07 b1 02 c0` -> 0xFF00:0x01, feature report 5, 7 bytes
  4. `06 01 ff 09 01 a1 01 85 06 ... 95 07 b1 02 c0` -> 0xFF01:0x01, feature report 6, 7 bytes (never used)
  **Rust/Windows porting caveat:** on Windows each top-level collection is its own HID device path
  (`&Col03` = report 8, `&Col04` = report 7, `&Col05` = report 5 on the Kilonova). All three report
  usage page 0xFF00 / usage 0x01, so pick by the declared feature report (or by probing).
  docs/kilonova-3335ic.md: "Col03 answers the bank reads, Col05 accepts and reads the short
  commands". A block read = SET feature 5 on the Col05 handle, then GET feature 8 on the Col03
  handle. OpenMouse (WebHID) sees one device and never had to deal with this; the node-hid probe did.
- How models sharing 0x002F are told apart: read the settings bank (see A3) and look at byte 9
  (`sinowealthDeviceOfBlock`, sinowealth/index.ts:97-100):
  ```ts
  if (block.length < 154) return null;
  return [M690_PRO(modelByte 0x13), KILONOVA_3335IC(modelByte 0x11)]
           .find(d => d.modelByte === block[0x09]) ?? null;   // null -> refuse everything
  ```
  The stronger footprint is the ASCII identify answer on report 5: `"2945"` = M690 PRO,
  `"2315"` = Kilonova 3335IC (`deviceId`, sinowealth/index.ts:69-88). OpenMouse does not use it
  for identification because browsers cannot read report 5 (see A2); a native port can.

### A2. Transport

- Command: SET_FEATURE report 5, 8 bytes on the wire incl. id: `05 cmd 00 00 00 00 00 00`
  (`sinowealthEncodeCommand`, sinowealth/index.ts:103-108). WebHID sends `frame.slice(1)` (7 bytes)
  with id 5.
- Short answer: GET_FEATURE report 5. **The firmware STALLs a report-5 GET unless wLength is
  exactly 8** (id + 7). Chrome uses 520 and gets STALL (captures/redragon-m690-pro/chrome-report5-stall.hex:
  `setup a1 01 05 03 01 00 08 02 status c0000004`). Native/hidapi with an 8-byte buffer works
  (OpenMouse Bridge, USBPcap `wLength 8`). Reply layout with id: `05 cmd b2 b3 00 00 00 00`;
  validated by `reply.length >= 4 && reply[0] == 0x05 && reply[1] == cmd` (sinowealth/index.ts:111-115).
- Block answer: GET_FEATURE report 8, 520 bytes incl. id. Only the prefix is meaningful
  (154 settings, 88 buttons), the rest is zero. Validation (`sinowealthCheckBlock`, :123-130):
  `block.length >= len && block[0] == 0x08 && block[1] == cmd`, and for the settings bank also
  `block[152] == 0xA5` (end marker `a5 00` at 152..153).
- Report 8 answers only after a block command (`11/12/21/22`); a report-8 read after `05 01` or
  `05 90` STALLs too (doc, Dead ends). Report-8 GET in Chrome uses 520 and works.
- Block write: SET_FEATURE report 8, 520 bytes incl. id (WebHID: 519 bytes after id).
- Reply normalisation in the client (m690-pro-hid.ts:705-713): if `bytes[0] != reportId`, prepend
  the id. hidapi on Windows already returns the id at [0].
- Timing (m690-pro-hid.ts:56-62):
  - `COMMAND_DELAY_MS = 60`: after SET 5, wait 60 ms before GET (vendor app waits 50-60 ms).
  - Block reads: `READ_ATTEMPTS = 3`, `READ_RETRY_DELAY_MS = 150` before each retry; each attempt
    re-sends the SET 5 command (`request`, :688-702). Writes are never retried.
  - `BLOCK_WRITE_SETTLE_MS = 200` after every block write (vendor leaves 150-400 ms).
  - Through the receiver after idle, the first write of a batch took 3.9-4.4 s per report; later
    ones 170-210 ms (doc "Receiver"). A write completes only once the mouse has taken it.
- Short commands (`shortCommand`, :661-674) are tried once, no retry. If the very first one fails,
  the client stops sending report-5 commands for the session (each costs the mouse a STALL).
- All operations are serialised through one queue.

Command table (docs/redragon-m690-pro-testing.md "Framing"):

| cmd | answer | meaning |
|---|---|---|
| `01` | report 5: `05 01 32 39 34 35 00 00` | identify, ASCII "2945" (M690 PRO) / "2315" (Kilonova). Through the receiver all zeros `05 01 00 ..` until the mouse links (vendor retries every ~7 s) |
| `11` / `12` | report 8, 154 / 88 B | cable bank: settings / buttons |
| `21` / `22` | report 8, 154 / 88 B | receiver bank: settings / buttons |
| `80` | report 5: `05 80 01 01` linked, `05 80 00 xx` off/asleep | receiver only (last byte read `01`/`02`, meaning unknown) |
| `90` | report 5: `05 90 11 pp` receiver, `05 90 10 0c` cable | status/battery, vendor polls every 30 s |
| `30` / `31 n` | | macro store / macro read: DO NOT USE (A8) |

### A3. First read-only request on connect (identify)

OpenMouse's first transaction is the settings bank read for the connected PID (`identify`,
m690-pro-hid.ts:529-537): `0x11` on 0x002E, `0x21` on 0x002F.

```
SET feature 5 : 05 21 00 00 00 00 00 00        (05 11 ... on the cable)
wait 60 ms
GET feature 8 : 520 bytes, expect 08 21 00 00 00 00 00 00 64 <model> ... a5 00 at [152..153]
```
Validate: `[0]==08`, `[1]==cmd`, length >= 154, `[152]==0xA5`; then `[9]` must be `0x13`
(M690 PRO) or `0x11` (Kilonova), otherwise refuse the device (no writes ever).
Captured Kilonova answer (captures/cosmic-byte-kilonova-3335ic/probes-receiver.hex line 4):
```
08 21 00 00 00 00 00 00 64 11 04 36 00 03 00 07 00 0f 00 1f 00 3f 00 9f 00 ...  ... ff 00 00 a5 00
```
Recommended native alternative/extra check (pure read): `05 01` on report 5 with an 8-byte GET;
answer `05 01 32 39 34 35 00 00` ("2945") or `05 01 32 33 31 35 00 00` ("2315"); zeros = receiver
not linked yet.

### A4. Read settings

Settings bank (154 bytes with id; `[0]=08 [1]=cmd [2]=00 [3]=00 (0x92 on writes) [4..7]=00`,
`[8]=0x64` on every bank seen).

M690 PRO layout (m690-pro.ts:100-108, decode :255-284, doc table):

| offset | meaning |
|---|---|
| 0x08 | 0x64 (constant in every capture) |
| 0x09 | model byte 0x13 (libratbag: sensor type) |
| 0x0A | low nibble polling code 1=125, 2=250, 3=500, 4=1000 Hz; high nibble preserved |
| 0x0B | high nibble = active stage, 1-based; low nibble = stage count (5) |
| 0x0C | disabled-stage bit mask (always 00; not written) |
| 0x0D + 2n | stage n DPI as 1-based index into the 24-entry label list (n = 0..4) |
| 0x0E + 2n | always 00, preserved |
| 0x2D + 3n | stage n indicator colour R,G,B (lighting, not porting) |
| 0x45..0x4E, 0x66+3n | lighting (not porting) |
| 0x98..0x99 | `a5 00` end marker |

```ts
const pollingCode = block[0x0a] & 0x0f;                  // 1..4 -> 125/250/500/1000
const stageCount  = block[0x0b] & 0x0f;
const activeStage = (block[0x0b] >> 4) - 1;              // 0-based
stages[n] = DPI_LABELS[block[0x0d + 2*n] - 1] ?? null;   // n = 0..4, always 5 stages decoded
```
DPI label list (`REDRAGON_M690_PRO_DPI_LABELS`, vendor Cfg.ini DPISET), index 1..24:
`250, 500, 800, 1000, 1200, 1500, 1750, 2000, 2250, 2400, 2750, 3000, 3200, 3500, 3750, 4000,
4500, 5000, 5500, 6000, 6500, 7000, 7500, 8000`. Code = position (1-based); NOT a linear formula
(raw*250 fits 500-3000 but 8000 is 0x18, not 0x20). No separate X/Y.

Kilonova 3335IC layout (sinowealth/index.ts:173-215):

| offset | meaning |
|---|---|
| 0x09 | model byte 0x11 |
| 0x0A | low nibble polling code, same map as M690 (1..4); captured 0x04 (rate not measured) |
| 0x0B | high nibble active stage 1-based, low nibble stage count (captured 0x36: 6 stages, stage 3) |
| 0x0D + 2n | LE16 per stage, n = 0..5: `DPI = (value + 1) * 100` |

```ts
const stageCount = block[0x0b] & 0x0f;           // must be 1..6, else throw
const activeStage = (block[0x0b] >> 4) - 1;      // must be < stageCount, else throw
dpi[i] = ((block[0x0d+2i] | block[0x0e+2i] << 8) + 1) * 100;   // i < stageCount
pollingHz = {1:125,2:250,3:500,4:1000}[block[0x0a] & 0x0f] ?? null;
```
Captured: `03 00 07 00 0f 00 1f 00 3f 00 9f 00` -> 400, 800, 1600, 3200, 6400, 16000.

Not present in either bank as decoded: LOD, debounce, angle snapping, ripple control, motion sync,
sleep timer. Report 7 input event (not needed): `07 10|11 01 <stage 1-5> <DPI code>`
(10 cable, 11 receiver) when the DPI button changes stage.

### A5. Write settings

No checksum. Frame (`redragonM690ProEncodeBlockWrite`, m690-pro.ts:391-398):
```ts
const frame = new Uint8Array(520);
frame.set(block.subarray(0, length));   // block as read, report id 08 first, [1] = cmd
frame[3] = length - 8;                   // 0x92 for the 154-byte settings bank, 0x50 for 88-byte buttons
if (trailer !== undefined) frame[length] = trailer;   // 0xA5 at [88] for the button block only
// rest zero
```
Sequence for the M690 PRO (`writeBlocks`, m690-pro-hid.ts:610-649), identical to the vendor app:
1. (receiver only) `05 80` link check; if it answers `05 80 00 ..` refuse (mouse off: the receiver
   accepts and reads back a write, but the mouse undoes it on reconnect). If report 5 is unreadable
   the write proceeds.
2. Re-read settings bank (`cmd 11/21`) and button bank (`cmd 12/22`).
3. Modify the settings copy (only the target bits).
4. SET 8 settings frame (`[3]=0x92`), sleep 200 ms.
5. SET 8 button frame, unchanged, `[3]=0x50`, `[88]=0xA5`, sleep 200 ms. (Vendor always rewrites
   both blocks even when only one changed.)
6. Read both banks back; they must equal what was written (byte [3] reads back 00, compare the
   154/88-byte copies whose [3] is 00).

Sequence for the Kilonova (m690-pro-hid.ts:617-637): link check, re-read settings bank, change,
then a guard: only bytes `0x0A` low nibble, `0x0B` high nibble, and `0x0D..0x18` may differ from
the original, else refuse. If nothing changed, send nothing. Send ONLY the settings frame
(`[3]=0x92`, no trailer, no button-block write), sleep 200 ms, read back and compare 154 bytes.

Field encoders:
```ts
// polling (both models): keep high nibble
next[0x0a] = (next[0x0a] & 0xf0) | code;          // code 1..4
// active stage (both): keep count nibble
next[0x0b] = ((stage + 1) << 4) | (next[0x0b] & 0x0f);
// M690 DPI: one byte, the byte after it kept
next[0x0d + 2*stage] = LABELS.indexOf(dpi) + 1;    // stage 0..4, dpi must be in the list
// Kilonova DPI: LE16
const index = dpi / 100 - 1;                       // dpi % 100 == 0, 400 <= dpi <= 16000
next[0x0d + 2*stage] = index & 0xff; next[0x0e + 2*stage] = index >> 8;   // stage 0..5, < count
```
Client rounding: M690 snaps to the nearest label (`redragonM690ProNearestDpi`); Kilonova uses
`min(16000, max(400, round(dpi/100)*100))`.

Persistence: there is no separate save/apply command; the block write is the save. The cable and
the receiver keep separate banks (cable writes do not change the receiver bank). The receiver bank
is a copy that follows the mouse live.

### A6. Per-model limits

| | M690 PRO | Kilonova 3335IC |
|---|---|---|
| DPI | 24 labels above (250..8000, uneven steps) | 400..16000 step 100 (range from capture + client; floor/ceiling unproven) |
| stages | 5 (count not editable, mask 0x0C not written) | up to 6 (count from 0x0B, not editable) |
| polling | 125/250/500/1000 (all confirmed by report interval, 1000 via OpenMouse) | 125/250/500/1000 assumed from M690 map |

### A7. Battery / link (report 5, native only)

`05 90` -> `sinowealthDecodeStatus` (sinowealth/index.ts:160-167):
```ts
const wireless = (reply[2] & 0x01) === 0x01;   // 0x11 receiver, 0x10 cable
const raw = reply[3];
if (wireless) battery = raw <= 100 ? raw : null;               // percent
else charge = raw == 0x01 ? "Charging" : raw == 0x02 ? "Full" (battery 100) : null;
```
Captured: Kilonova `05 90 11 46` = 70 %; M690 receiver `05 90 11 64`/`11 63`; M690 cable
`05 90 10 01` charging, `10 02` charged. While `05 80` says unlinked the receiver answers its last
value: report battery as unknown then. `05 80`: `[2]==0x01` linked.

### A8. Dangerous / avoid

- `30` (macro store, a write `08 30 ..`) and `31 n` (macro read): an empty macro made the vendor app
  report a settings error until Restore. OpenMouse never sends them.
- Writing through the receiver while `05 80` says unlinked (silently undone later).
- Button-block writes on the Kilonova (its button bank reads `08 22` + all zeros; layout unknown).
- Any Kilonova byte outside 0x0A low nibble / 0x0B high nibble / 0x0D..0x18.
- Feature report 6 (0xFF01) is never used by the vendor app; do not touch.
- No firmware update, reset or pairing commands are known or implemented here.
- Do not run the vendor app at the same time (it rewrites the bank; read-back fails).

### A9. Not porting now (mention only)

M690 lighting (0x45 effect, 0x46/0x48/0x4C brightness<<4|speed/slot, 0x66 colour slots, 0x2D stage
colours), button block (`12/22`, 4-byte slots from offset 8, codes `11 xx`, `41 xx`, `21 mods usage`,
`22 b0 b1 b2`, `50 xx`, `70 n mode count`), macros.

---------------------------------------------------------------------------------

## B. sinowealth-520 (usage page 0xFF02): AULA SC380 Pro, LEOBOG GM3, Royal Kludge M30

Files: `src/drivers/sinowealth-520/hid.ts` (+test), `src/aula/index.ts` (+test), `src/drivers/aula/hid.ts`
(+test), `src/leobog/index.ts`, `src/leobog/onboard.ts` (+`index.test.ts`), `src/drivers/leobog/hid.ts`
(+test), `src/drivers/royal-kludge/m30-hid.ts` (+test), docs `aula-sc380-pro.md`, `leobog-gm3.md`,
`royal-kludge-m30.md`. No capture folders exist in the repo for these three (evidence is in docs and
test fixtures only).

### B1. Device matching

- VID `0x258A`; PIDs `0x0136` (cable) and `0x0138` (2.4 GHz receiver), shared by all three models.
- Registry (src/drivers/registry.ts:146-149): one `Sinowealth520HidClient` claims them;
  ```ts
  static isSupported(d) { return AulaSc380ProHidClient.isSupported(d) || LeobogGm3HidClient.isSupported(d); }
  // AULA (drivers/aula/hid.ts:28-43): vid==0x258a && pid==0x0138 && some collection (recursive)
  //   with usagePage==0xff02 && usage==0x02 && featureReports contains reportId 9
  // GM3 (drivers/leobog/hid.ts:226-230,100-109): vid==0x258a && pid in {0x0136,0x0138} &&
  //   ANY collection (recursive, any usage page) has feature reportId 9
  ```
  So 0x0138 needs 0xFF02:0x02 + report 9 (or any report 9); 0x0136 needs any collection with feature
  report 9 (GM3 rule does not check the usage page). The M30 has no `isSupported`; it is reached via
  these. Descriptor in test fixtures: one collection `usagePage 0xff02, usage 2, featureReports
  [{reportId 9, reportSize 8, reportCount 519}]`.
- Model signature, the FIRST and only request before handing off (sinowealth-520/hid.ts:93-126):
  command `0x05`, argument `0x01`, length 6. Reply data must start `04 00 00 00 00`; byte 5 is the
  model:

  | data[5] | model | brand | accepted on |
  |---|---|---|---|
  | `0x2E` | AULA SC380 Pro | AULA | 0x0138 only; on 0x0136 refused ("receiver only") |
  | `0x22` | LEOBOG GM3 | LEOBOG | 0x0136 and 0x0138 |
  | `0x26` | Royal Kludge M30 | Royal Kludge | 0x0136 and 0x0138 |
  | other / prefix mismatch | refuse, nothing else is sent | | |

  (GM3 doc: `05` with every sub-command answers `04 00 00 00 00 22`; the vendor app reads 7 bytes
  `04 00 00 00 00 22 00`.)
- `verified` flags: GM3 `LEOBOG_GM3_PRODUCTS` 0x0136 `verified: true`, 0x0138 `verified: true`
  (leobog/index.ts:49-62). AULA and M30 have no flag in code. Docs: AULA receiver hardware-verified
  (polling, active stage, independent X/Y DPI; persistence through power cycle not tested); cable
  0x0136 not registered for AULA. M30 verified on both paths (fw V2.0.6) for DPI stages, active
  stage, polling 500->1000->500, button table.

### B2. Transport

- Every exchange is feature report 9, 520 bytes on the wire including the id (WebHID: 519 bytes
  after the id). Request = SET_FEATURE 9, then GET_FEATURE 9.
- Frame with id (`leobogGm3BuildRequest`, leobog/index.ts:95-110; `encodeSc380ProReport`,
  aula/index.ts:22-34, which builds the same thing without the id):
  ```
  [0] 0x09 report id
  [1] checksum = (sum of bytes [2..519]) & 0xFF
  [2] command
  [3] argument / sub-command
  [4] 0x01
  [5] 0x00
  [6..7] LE16 length = number of data bytes (write) or bytes wanted back (read)
  [8..]  data (reads: zeros of that length; device times out if the length is wrong)
  rest   zero padding to 520
  ```
  ```ts
  // AULA encoder, payload WITHOUT report id (519 bytes):
  payload.set([command, argument, 1, 0, length & 0xff, length >> 8], 1);
  if (data) payload.set(data, 7);
  payload[0] = payload.reduce((s, b) => s + b, 0) & 0xff;   // payload[0] is 0 while summing
  ```
- Reply: same header echoed (`[2]=cmd [3]=arg [4]=01 [5]=00 [6..7]=len`), data at [8] (with id).
  The reply's checksum byte for short replies equals the request's (header only, data not
  included): link reply `09 09 07 00 01 00 01 00 01`, battery reply `09 0C 09 01 01 00 01 00 64`.
  For the settings reply (cmd 0x44) the checksum covers header + data:
  `sum(reply[2 .. 8+len-1]) & 0xFF == reply[1]` (aula/index.ts:43-48; padding past the data not
  included). AULA and the M30 receiver path check it; M30 cable replies FAIL it (doc) and are
  accepted on header match only; the GM3 client checks no checksum, only `[2] == expected cmd`.
- Report-id alignment: WebHID may or may not include the id; because the checksum byte can itself be
  0x09, decoders try "id present" first then "id absent". With hidapi on Windows the id is present.
- Reply matching / stale buffers: the GM3 feature buffer may still hold the previous command's
  answer (a `44 00` read can return the `09 01` answer). GM3 client: accept only if `[2]` equals the
  requested command; otherwise re-send, up to 3 attempts. AULA/M30 decoders throw on mismatch.
- Timing:
  - Signature read (wrapper): SET, sleep 30 ms, GET. No retry.
  - AULA (`read`, drivers/aula/hid.ts:159-164): SET, sleep 30 ms, GET. Write: SET write, sleep 250 ms,
    then re-read and verify. No retries.
  - M30: SET, sleep 30 ms, GET. Status read retried up to 3 times with 100 ms between. Write: read,
    edit, SET write (no gap), sleep 250 ms, read back.
  - GM3 (`exchange`, drivers/leobog/hid.ts ~870-930): SET, sleep 50 ms, GET raced against a deadline;
    retries sleep 50 ms first. Deadlines: link 600 ms (3 attempts), battery 3 attempts sharing one
    600 ms budget, status block read 600 ms, write-path block reads 2500 ms (cable replies took up to
    ~2.1 s once in 23). Write: read block, decode-check, **sleep 80 ms (WRITE_GAP_MS)**, SET write,
    sleep 50 ms, read back with 2500 ms deadline, verify. The cable ignores a write sent with no gap
    after the read reply (vendor leaves ~60 ms) - verified on hardware for GM3.
  - GM3 sleep/no-answer: when the mouse sleeps the receiver accepts block commands and never answers
    (HID ~5 s timeout). After a failed block read the client reopens the handle and backs off 1 s.

### B3. First read-only request on connect

Signature read, identical for all three models:
```
SET feature 9 (520 B): 09 0D 05 01 01 00 06 00 00 00 ... 00
   checksum 0x0D = 0x05 + 0x01 + 0x01 + 0x00 + 0x06 + 0x00
wait 30 ms
GET feature 9: 09 cs 05 01 01 00 06 00 04 00 00 00 00 <model> ...
   validate [2]==05 [3]==01 [4]==01 [5]==00 [6]==06 [7]==00; data = [8..13]
   data[0..4] must be 04 00 00 00 00; data[5] = 0x2E AULA / 0x22 GM3 / 0x26 M30
```
(No checksum check on this reply in the code. A mismatch or unknown model refuses the device with
nothing else sent: sinowealth-520/hid.test.ts:66-78.)

### B4. Read settings

Read request: cmd `0x44`, arg `0x00`, length 400 (`0x0190`) ->
`09 D6 44 00 01 00 90 01` + 400 zero bytes + padding (leobog/index.test.ts:257-261).
Reply data = 400 bytes at frame [8..407].

400-byte block layout (union of AULA doc/codec and GM3 onboard.ts; offsets into the data):

| off | meaning | notes |
|---|---|---|
| 0 | `0x64` marker (GM3 doc: "DPI floor 100") | AULA decode requires == 0x64 |
| 1 | `0x18` (AULA: PAW3311 sensor code, checked `(b & 0x1F) == 0x18`; GM3 doc: DPI ceiling/1000 = 24) | meaning disputed, value is 0x18 on all three |
| 2 | polling: AULA/M30 low nibble, GM3 whole byte; 1=125, 2=250, 3=500, 4=1000 Hz | |
| 3 | high nibble active stage (1-based), low nibble stage count (1..6) | |
| 4 | unknown (00 in captures) | |
| 5 | debounce index 1..6 = 2, 4, 6, 8, 10, 12 ms (GM3 only, verified 2 ms->01, 12 ms->06) | AULA/M30 do not expose it |
| 6 | unknown | |
| 7 + 2n | X DPI stage n, LE16, `DPI = (v + 1) * 100`, n = 0..5 | |
| 27 + 2n | Y DPI stage n, same encoding | AULA: independent X/Y verified on hardware; GM3 doc calls it "the same six values again" and keeps both equal |
| 43.. | 26-byte records introduced by `44 01` (lighting?) | undecoded, copy through |
| 74 (0x4A) | GM3 auto-sleep idle minutes, 0 = off (vendor 1..20) | GM3 only |
| 76 (0x4C) | GM3 battery percent cached in the block (receiver; stale over cable) | GM3 only |
| 256.. | cable reply carries a second copy of the block; receiver is zero-padded | GM3 doc, unexplained |

AULA/M30 decode (`decodeSc380ProSettings`, aula/index.ts:56-75):
```ts
const count = block[3] & 0x0f;  const active = (block[3] >> 4) - 1;
const polling = [125,250,500,1000][(block[2] & 0x0f) - 1];
if (block[0] !== 0x64 || (block[1] & 0x1f) !== 0x18 || count < 1 || count > 6
    || active < 0 || active >= count || polling === undefined) throw;
x[n] = (u16le(block, 7 + 2n) + 1) * 100;  y[n] = (u16le(block, 27 + 2n) + 1) * 100;   // n < count
if any > maxDpi (AULA 12000, M30 24000) throw;
```
GM3 decode (`leobogGm3DecodeOnboard`, onboard.ts:87-129) returns null unless: count 1..6, active <
count, `block[2]` in 1..4 (whole byte), `block[5]` in 1..6, `block[0x4A] <= 120`, the two tables
are equal for all 6 entries, every enabled stage in 100..24000 step 100. Battery from the block is
used only if 1..100.

Not present: LOD, angle snapping, ripple, motion sync (none located in any of the three).

### B5. Write settings

Write: cmd `0x04`, arg `0x00`, length 400, data = the whole 400-byte block as read with only the
target field changed. Header `09 cs 04 00 01 00 90 01`, data at [8..407], checksum over everything
from [2]. Read-modify-write, then read back with `0x44` and verify the field. No separate save/apply
command: the write persists (GM3/M30 docs; AULA power-cycle persistence untested).

Field edits:
```ts
// AULA / M30 polling: keep high nibble
block[2] = (block[2] & 0xf0) | code;                 // code = index in [125,250,500,1000] + 1
// GM3 polling: whole byte
block[2] = index + 1;
// active stage (all): keep count nibble
block[3] = ((stage + 1) << 4) | (block[3] & 0x0f);   // GM3 rebuilds with the decoded count: same result
// DPI stage (AULA x/y separately; M30 and GM3 x = y)
u16le(block, 7 + 2*stage)  = x / 100 - 1;
u16le(block, 27 + 2*stage) = y / 100 - 1;
// GM3 debounce
block[5] = [2,4,6,8,10,12].indexOf(ms) + 1;
// GM3 sleep minutes (0..20)
block[0x4A] = minutes;
```
GM3 stage count (`leobogGm3WithStageCount`, onboard.ts:202-237): entries at/after the new count are
zeroed in both tables; newly enabled stages that were disabled and read <= 100 DPI are filled with the
last value > 100 in table A; active clamped to `count - 1`.

Per-client preconditions before a write:
- AULA: re-send signature (`05 01`, must be `04 00 00 00 00 2E`), then link `07 00` must answer data
  `01`, else "Wake the mouse"; read settings; edit; write; 250 ms; read back + verify.
- GM3: no link gate on writes; refuse if the block read does not decode; 80 ms gap; write; 50 ms;
  read back + verify.
- M30: no identify/link on writes; read; edit; write; 250 ms; read back + verify.

The vendor apps also send `01 00` (80-byte button table) before every save and a `0B 00` clock write
at startup; neither is required for a settings write (GM3 doc: `44 00` then `04 00` applies on its own).

### B6. Per-model limits

| | AULA SC380 Pro | LEOBOG GM3 | Royal Kludge M30 |
|---|---|---|---|
| DPI | 100..12000 step 100 (`SC380_PRO_MAX_DPI`) | 100..24000 step 100 | 100..24000 step 100 (user-confirmed 24000 in UI) |
| stages | count from block, 1..6, not editable | 1..6, count editable | count from block, 1..6, not editable (doc mentions four stages in its capture) |
| X/Y | separate X and Y | single (both tables written equal) | single (x = y written) |
| polling | 125/250/500/1000 | 125/250/500/1000 | 125/250/500/1000 |
| debounce | - | 2/4/6/8/10/12 ms | - |
| sleep | - | 0 (off) or 1..20 min | - |

### B7. Battery (receiver 0x0138)

- Link: cmd `0x07` arg `0x00` len 1 -> request `09 09 07 00 01 00 01 00 00..`; reply data[0]
  `01` = mouse linked/awake, `00` = asleep (receiver then answers battery from its cache).
- Battery: cmd `0x09` arg `0x01` len 1 -> request `09 0C 09 01 01 00 01 00 00..`; reply data[0]
  = percent (0..100; >100 rejected). Hardware reply `09 0C 09 01 01 00 01 00 64` = 100 %. No
  charging bit. GM3 calls it "command pair 09 09" in comments but the bytes are cmd 09 / sub 01.
- Both are receiver-only: on the 0x0136 cable they answer `ERROR_GEN_FAILURE` or a stale buffer.
  GM3 shows no battery on the cable; M30 shows none at all; AULA is receiver-only.
- GM3 reads link first, then block, then battery; falls back to block byte 0x4C if the live query
  fails (the block value can lag: 91 % vs live 100 %).

### B8. Dangerous / avoid

- `01 00` button-table write (80 bytes, 4-byte codes): fire-and-forget, no read-back, overwrites every
  binding made in the vendor app. Not needed for settings.
- `03 00` macro upload: no verified slot selector; OpenMouse refuses to send it.
- `0B 00` clock write (14 bytes `year LE, month, day, hour, min, sec, weekday, ...`): vendor startup
  only; unnecessary.
- Writing a block that did not decode (stale/misaligned buffer) - always decode-check first.
- Running the vendor app concurrently (GM3 app re-applies its cached `profile.dct`).
- No firmware-update, factory-reset or pairing command is documented or implemented. GM3 firmware
  version = USB bcdDevice (`REV_0213` = V2.1.3), not a vendor command.

### B9. Not porting now (mention only)

Buttons (GM3 `01 00` 80-byte table, M30 six 4-byte codes e.g. `01 01 01 00` left, `05 04 00 00`
DPI cycle), GM3 macros (`03 00`), lighting (undecoded `44 01` records at offset 43+).

---------------------------------------------------------------------------------

## C. Overlap with Glorious on VID 0x258A

- `GloriousSinowealthHidClient` (src/drivers/glorious/sinowealth-hid.ts:151-156,
  src/glorious-sinowealth/index.ts:61-65): claims `258a:0036` "Model O / O-", `258a:0033`
  "Model D / D-" (and `3794:a000` Model O Eternal), all `verified: false`. Rule: PID in that list AND
  the union of feature report ids over collections with usagePage 0xFF00 (any usage, recursive)
  contains 5 AND (4 or 6). Same libratbag framing family as (a) but config on report 4 (or 6 "long"),
  6-byte command frame on report 5, config 123..167 bytes, commands 0x01/0x11/0x21/0x31/0x1A.
  Deliberately does NOT claim the generic `0x0027` (old Model O fw V102 shared with other brands).
- `GloriousClassicHidClient` (src/drivers/glorious/classic-hid.ts:111-117, vendors.ts:546-599):
  VID 0x258A (or 0x320F / 0x3794) with PIDs 0x2011, 0x2022, 0x2012, 0x2023, 0x2013, 0x2024, 0x2014,
  0x2025, 0x2019, 0x2033, 0x201D, 0x2039, 0x823A, 0x2015, 0x2027, 0x2018, 0x2031, 0x201A, 0x2034,
  0x821A, 0x831A, 0x827A, 0xA312, 0xA300; first feature report on a 0xFF01/0xFF00/0xFFFF collection.
- Separation: purely by PID. (a) = {0x002E, 0x002F}, (b) = {0x0136, 0x0138}, Glorious =
  {0x0033, 0x0036, 0x20xx, 0x8xxx, 0xA3xx}; disjoint. The registry is first-match
  (`DEVICE_DRIVERS.find`), with the SinoWealth-520 entry at registry.ts:149, M690 at :165, Glorious
  at :279-285. The M690 test asserts `258a:2011` is not claimed (m690-pro.test.ts:331-339). Within
  0x002F the M690 vs Kilonova vs unknown split is the bank byte 9 check (A1). Other 0x0136/0x002E
  PIDs in the repo (Hitscan 0x3770:0x0136, Lamzu 0x373E:0x002E) are on other VIDs.

---------------------------------------------------------------------------------

## D. Test vectors (values -> bytes)

1. **M690 polling 125 -> 500 Hz write** (src/drivers/redragon/m690-pro.test.ts:61-66, 75-80,
   127-130): read bank `08 11 00 00 00 00 00 00 64 13 01 35 00 02 00 04 00 08 00 0c 00 18 ...`
   -> 520-byte write identical except `[3] = 0x92` and `[0x0a] 01 -> 03`:
   `08 11 00 92 00 00 00 00 64 13 03 35 00 02 00 04 00 08 00 0c 00 18 ...  a5 00` then zero padding.
   Matches captures/redragon-m690-pro/polling-125-to-500-cable.hex byte for byte.
2. **M690 DPI codes** (m690-pro.test.ts:166-179): 250 -> `[0x0d+2s]=0x01`, 3000 -> `0x0c`,
   8000 -> `0x18`, `[0x0e+2s]` stays `0x00`, for s = 0..4; 750 is rejected; nearest(760) = 800.
   Decode (:88-98): bank above -> 125 Hz, 5 stages, active 2 (0-based), [500,1000,2000,3000,8000].
3. **M690 button-block write framing** (m690-pro.test.ts:132-138): unchanged 88-byte button block ->
   `[3] = 0x50`, `[88] = 0xA5`, zero padding to 520.
4. **Kilonova decode** (m690-pro.test.ts:39-53, sinowealth/index.test.ts:53-58):
   bank `...64 11 04 36 00 03 00 07 00 0f 00 1f 00 3f 00 9f 00...` -> stageCount 6, activeStage 2,
   [400, 800, 1600, 3200, 6400, 16000], 1000 Hz. Write behaviour (m690-pro.test.ts:449-456):
   setDpiStageValue(1, 1749) writes 1700 = index 16 -> `[0x0f]=0x10, [0x10]=0x00`; 99999 -> 16000
   (`0x9f 0x00`); exactly one block write each (settings only). Active stage 5 -> `[0x0b]=0x66`.
5. **Bank short answers** (sinowealth/index.test.ts:86-96, m690-pro.test.ts:229-238):
   `05 01 32 33 31 35 00 00` -> "2315"; `05 01 32 39 34 35 00 00` -> "2945";
   `05 80 01 01 ..` -> linked, `05 80 00 01 ..` -> not linked; `05 90 11 46` -> wireless 70 %;
   `05 90 11 63` -> 99 %; `05 90 10 01` -> cable charging; `05 90 10 02` -> full (100);
   encode(0x90) -> `05 90 00 00 00 00 00 00`.
6. **520 frames + checksum** (src/leobog/index.test.ts:37-44, 62-68, 257-270):
   battery `09 0C 09 01 01 00 01 00` (+ zeros; 0x0C = 09+01+01+01);
   link `09 09 07 00 01 00 01 00` (0x09 = 07+01+01);
   config read `09 D6 44 00 01 00 90 01` (+400 zeros; 0xD6 = 44+01+90+01);
   config write of the captured GM3 block `09 45 04 00 01 00 90 01 <400 bytes>` (0x45 = (04+01+90+01
   + sum(block)) & 0xFF). Signature read (derived, not in a test): `09 0D 05 01 01 00 06 00`.
7. **400-byte block decode/encode** (src/leobog/index.test.ts:85-130, 161-195): captured GM3 block
   starts `64 18 04 16 00 01 00 07 00 09 00 0F 00 2F 00 47 00 77 00 00 00 00 00 00 00 00 00 07 00 09
   00 0F 00 2F 00 47 00 77 ...`, `[0x4A]=05`, `[0x4C]=5B` -> 6 stages, active 0,
   [800,1000,1600,4800,7200,12000], 1000 Hz, debounce 2 ms, sleep 5 min, battery 91.
   Stage 1 -> 1100 DPI changes only offsets 9 and 29 to `0A 00`; active 4 -> `[3]=0x56`;
   500 Hz -> `[2]=3`; 125 Hz -> `[2]=1`; debounce 12 ms -> `[5]=6`; count 5 -> `[3]=0x15` and
   offsets 17..18, 37..38 zeroed.
8. **AULA X/Y + polling write** (src/drivers/aula/hid.test.ts:10-14, 72-81): block
   `64 18 04 26 00 02 00 07 00 0F 00 17 00 2F 00 47 00 77 00` (+ Y copy at 27) -> active 1,
   [800,1600,2400,4800,7200,12000], 1000 Hz. After setPollingRate(500), setDpiStageAxes(0,900,1000),
   setActiveDpiStage(0): x[0]=900 (`08 00` at 7), y[0]=1000 (`09 00` at 27), polling 500, active 0,
   untouched byte 399 kept. src/aula/index.test.ts:131-137: encode(0x04, 0, 3, [1,2,3]) ->
   519-byte payload `[cs, 04, 00, 01, 00, 03, 00, 01, 02, 03, 0...]`, cs = sum of the rest.

---------------------------------------------------------------------------------

## E. Captures vs code, open questions, unproven parts

Agreement:
- M690: every capture write is reproduced byte for byte by the codec (polling, colours, buttons
  trailer); DPI list codes 01/0c/18 and polling codes 1..4 confirmed by report interval
  (8/4/2/1 ms). `05 80` gate and receiver "undo when off" are in the captures.
- Kilonova: `probes-receiver.hex` matches the test fixtures exactly (identify, link, status, both
  banks). It is read-only; Kilonova WRITES are not in any capture (claimed confirmed in PR #249).

Disagreements / quirks:
- Some later OpenMouse-session capture lines (openmouse-receiver-session.hex) show settings writes
  without the following button-block write, while the driver always writes both. Probably the
  README's "unchanged" elision; unverified. Whether the M690 needs the button rewrite at all is
  unknown; the Kilonova path writes settings only and works.
- `kilonovaStatus` reads bank `0x21` hard-coded (m690-pro-hid.ts:303) while identify/writes use the
  PID's configCommand. Harmless on 0x002F; would be wrong on a Kilonova cable (0x002E, unknown).
- 0x0136 byte 1 of the 400-byte block: AULA treats 0x18 as a sensor code, GM3 doc as DPI ceiling
  /1000 (24) - but AULA's max is 12000. Meaning unresolved; only the check `== 0x18` is safe.
- M30 cable replies have a non-matching checksum; receiver replies match. Validate cable replies by
  header + decoded block only.
- Polling byte: AULA/M30 write the low nibble only, GM3 writes the whole byte and requires the whole
  byte to be 1..4 on decode. With captured blocks the high nibble is 0, so both agree.
- GM3 doc says the two DPI tables are identical copies; AULA hardware-verified them as independent
  X and Y. Treat 7 = X, 27 = Y; write both equal on GM3/M30.
- GM3 write gap: cable ignores a write sent right after the read reply; AULA/M30 clients do not wait.
  Use >= 80 ms gap on all 0x0136/0x0138 models in the port (harmless, proven needed on GM3 cable).

Unproven / guessed:
- Kilonova: polling map (assumed from M690; only 0x04 seen, rate not measured), DPI floor 400 and
  ceiling 16000 (taken from the one captured table), stage count limit 6, cable PID, whether `05 90`
  over its cable returns charge codes, button bank layout.
- Meaning of `05 80` last byte (`01`/`02`), report 7 third byte, M690 0x0C disabled mask.
- AULA cable path 0x0136 (listed in vendor utility, refused by OpenMouse); AULA persistence across
  power cycle; AULA/M30 debounce, sleep and battery-in-block offsets (only verified on GM3).
- `44 01` 26-byte records and the cable's second block copy after offset 255 (GM3).
- Native Windows collection split for (a) (Col03/Col05 separate paths) is documented only in the
  Kilonova doc's node-hid session; OpenMouse's own driver runs on WebHID.


## Redragon M910-KS

Same ids, blocks and writes as the M690 PRO (byte 9 = `0x13`). The identify command (`05 01`, read only) answers
`2876` instead of `2945`; DPI label 3 is 750 (not 800) and label 13 is 3250 (not 3200). No identify answer = treated as
an M690 PRO, as OpenMouse does. Source: OpenMouse @f9aa90b, `src/redragon/m690-pro.ts`, `src/drivers/redragon/m690-pro-hid.ts`.
