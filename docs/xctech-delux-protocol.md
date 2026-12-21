# XCTECH (248A:5B2E / 5B2F) and Delux OEM (1D57)

> Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253. The wire facts below were re-derived from that code and its docs/tests; nothing here was measured on hardware by Wispmouse unless a line says so.

## What Wispmouse does with it

`driver/xctech.rs`: Kmart 43499755 / Delux M800 Pro / INPHIC IN9 recognised from the status reply (model tag M802 = Delux M800 Pro, exact M9094 = INPHIC IN9, else Kmart) with battery; no setting is read or written (write-only firmware, receiver-only writes, command 0x0F never). `driver/delux.rs`: Delux M800 Mini / M600 Pro by PID + product name, with no traffic at all.

## Sources (OpenMouse mouse-protocol, AGPL-3.0, commit 7f0c253)

`src/kmart/index.ts`, `src/drivers/kmart/hid.ts`, `src/inphic/index.ts`, `src/delux/index.ts`, `src/drivers/delux/hid.ts`, `src/compx/x11-dpi.ts`.

---

## Protocol notes

Source: OpenMouse `mouse-protocol` @ 7f0c253 (AGPL-3.0). Extracted read-only. All
hex is lowercase. Unless stated, "payload" offsets EXCLUDE the HID report id
(what WebHID `sendFeatureReport(id, payload)` takes); "full" offsets include it
at [0] (what hidapi `send_feature_report` / `get_feature_report` buffers hold).

---------------------------------------------------------------------------
## PART A: XCTECH "Kmart" protocol (Kmart 43499755, Delux M800 Pro, INPHIC IN9)

Files: `src/kmart/index.ts` (codec), `src/drivers/kmart/hid.ts` (client),
`src/inphic/index.ts` (re-exports only), tests `src/kmart/index.test.ts`,
`src/drivers/kmart/hid.test.ts`, docs `docs/inphic-in9-testing.md`,
`docs/delux-m800-pro-testing.md`.

### A1. Device matching

| Item | Value |
|---|---|
| VID | `0x248a` (XCTECH) |
| PIDs | `0x5b2e` wired (USB cable), `0x5b2f` 2.4 GHz receiver |
| Vendor collection | usage page `0xff00`, usage `0x01` |
| Report | feature report id `0x0c`, 32 bytes payload (33 incl. id) |
| Product strings seen | `Wireless-Receiver` (test), `XCTECH Wireless-Receiver` (M800 Pro, bcd 0121), `SSCYPL Wireless-Receiver` (IN9, bcd 0177) |
| Interface | USB interface 1 (Windows `MI_01`, IN9 at `COL04`) |

`isSupported` (hid.ts:120-125):
```ts
vendorId === 0x248a && (productId === 0x5b2e || productId === 0x5b2f)
  && (collections.length === 0            // native adapter: no collection info, accept
      || hasControlCollection(collections)) // recursive: some collection with usagePage 0xff00,
                                            // usage 0x01 AND a featureReport with reportId 0x0c
```
Registry: brand "Kmart", score 7 (registry.ts:192-193). Product string is NOT checked.

Verified flags:
- Receiver `0x5b2f`: status read + writes verified on hardware (Kmart: status, polling write w/ read-back, DPI write; M802: status, 0x05, 0x07 + others cross-checked with open-source drivers; IN9: frames captured from vendor configurator v1.1.5).
- Wired `0x5b2e`: NEVER exercised on hardware for any of the three models. Client reads status on it but refuses every write (`requireVerifiedPath`, hid.ts:751-755). Bluetooth unverified.

#### How the client tells the three models apart (`deviceBrand`)
All three share VID/PID, collection, framing. Identity comes only from the
status reply (cmd `0x20`) model signature, decided in `applyModelIdentity`
(hid.ts:365-383), evaluated on every status read, latching (never reverts):

1. `modelTag` = ASCII of payload[7..10] (4 chars). If `modelTag === "M802"` → Delux M800 Pro (`detectedBrand = "Delux"`, `isM802`).
2. else if `firmwareTag === "M9094"` → INPHIC IN9 (`"INPHIC"`, `isIn9`). `firmwareTag` = modelTag + payload[11] as a char ONLY if payload[11] is `0-9`, `A-Z` or `a-z` (else ""). So IN9 needs the exact 5 bytes `4d 39 30 39 34`; "M9095" stays Kmart (hid.test.ts:673-679).
3. else → Kmart 43499755 (default `"Kmart"`). Kmart unit seen: payload[7..11] = `4d 33 36 31 32` → "M3612".

Note M802 payload[11] = `0x25` ('%', not alnum) so firmwareTag = "M802".
`deviceBrand()` returns "Kmart" until the first status read completes.

Per-sensor differences (status payload[14]):
| Code | Sensor | DPI ladder | Wire code | Used by |
|---|---|---|---|---|
| `0x25` | PMW3325 | 200–5000 step 100 (49 values), then 5500, 6000, 6400, 7000, 7500, 8000, 8500, 9000, 9500, 10000 (59 total) | 1-based index in that list (200→1, 400→3, 800→7, 1200→0x0b, 1600→0x0f, 2400→0x17, 3200→0x1f, 6400→0x34, 10000→0x3b) | Kmart M3612, INPHIC IN9 |
| `0x70` | PAW3370 ("M802") | 50–10000 step 50 (200 values), then 10100–19000 step 100 (90 values) (290 total) | 0-based index (= DPI/50 − 1 up to 10000; 10100→200, 19000→289) | Delux M800 Pro |
| other | — | none | DPI writes refused ("no verified DPI table") | — |

```ts
PMW3325 = [...Array.from({length:49},(_,i)=>(4+i*2)*50), 5500,6000,6400,7000,7500,8000,8500,9000,9500,10000]
PAW3370 = [...Array.from({length:200},(_,i)=>(i+1)*50), ...Array.from({length:90},(_,i)=>10100+i*100)]
```
Stage codes are 16-bit little-endian on the wire (all PMW3325 codes < 0x100; PAW3370 codes up to 289 = `0x0121` use the high byte).

### A2. Transport

- Feature reports only (SET_FEATURE / GET_FEATURE), report id `0x0c`, payload exactly 32 bytes, zero padded (33 bytes incl. id). No input/output reports used. (IN9 doc mentions input report `0x05` notifications: not used.)
- Request payload layout (`kmartRequest`, index.ts:248-270):

| payload off | read request | write request |
|---|---|---|
| 0 | `0x01` | `0x01` |
| 1 | command | command |
| 2 | `0x00` | `0x00` |
| 3 | sequence (u8) | sequence (u8) |
| 4 | `0x00` | chunk (`0x01` for single-frame writes; macro uses `(index<<4)|total`) |
| 5 | `0x00` | data length N (max 26) |
| 6..6+N-1 | — | data |
| rest | `0x00` | `0x00` |

  Byte 4 = `0x01` is effectively the "write" flag. No checksum anywhere.
- Sequence: client-wide counter, pre-incremented, `& 0xff`; first value sent is `0x01`. Every frame (reads and writes) consumes one.
- Read cycle (`queryStatus`, hid.ts:764-781): SET_FEATURE request → sleep 10 ms → GET_FEATURE id `0x0c` → normalise (if buf[0]==0x0c && buf[1]==0x01, drop the first byte) → accept iff `payload[3] == sequence && (payload[4] != 0 || payload[5] != 0)`. Otherwise retry with a NEW sequence, up to 3 attempts total, then error "status reply did not match". (An all-zero payload[4..5] is an unprocessed echo of the request, seen on 5b2f when the sequence collides with the receiver's last-seen one after reconnect.)
- Write cycle (`write`, hid.ts:783-787): SET_FEATURE, then sleep 60 ms. No GET_FEATURE / ack read after writes. Verification, where done, is a fresh status read.
- All operations serialised through one promise queue per client.
- Receiver asleep: status reply payload[2] = `0x02` and payload[20] = `0x00`. `linked = payload[2]==0x00 && payload[20]==0x01`. On PID `0x5b2f` every write is preceded by a status read and refused if `!linked` ("The mouse is asleep. Move it"). Wired PID is not gated on link (link byte unverified there; writes blocked anyway).
- Client poll interval suggestion: 30 s.

### A3. First read-only request on connect (identify)

Status query, cmd `0x20`, sequence `s`:
```
full (33 B): 0c 01 20 00 <s> 00 00 00 ... 00        (payload = 32 B starting 01 20 00 <s>)
```
Reply payload (32 B; offsets excl. id):

| off | meaning |
|---|---|
| 0 | `0x01` |
| 1 | `0x20` (echoed command; validated) |
| 2 | `0x00` linked / `0x02` asleep (receiver) |
| 3 | echoed sequence (validated) |
| 4 | `0x01` |
| 5 | `0x10` (16 = length of data) |
| 6 | `0x00` |
| 7..10 | model tag ASCII; payload[7] must be `'M'` (0x4d) else decode error |
| 11 | 5th signature char (IN9 `'4'`); else firmware-revision char or non-alnum |
| 12, 13 | unknown (`01 11` Kmart, `01 00` M802/IN9) |
| 14 | sensor code (`0x25` PMW3325, `0x70` PAW3370) |
| 15 | `(activeStage+1) << 4 | enabledStageCount` (active is 0-based in decode: `max(0,(b>>4)-1)`) |
| 16 | polling interval ms (`08`=125, `04`=250, `02`=500, `01`=1000). `0xff` on M802 and IN9 = not reported |
| 17 | battery percent (clamped to 100) |
| 18 | charge state: 0 discharging, 1 charging, 2 full (→ report 100 %) |
| 19 | `0xff` |
| 20 | link: `0x01` online, `0x00` asleep/offline |
| 21..31 | ignored (IN9 has non-zero junk here) |

Validation in `kmartDecodeStatus` (index.ts:291-315): length ≥ 21, payload[1]==0x20, payload[7]=='M'.

Captured replies (full, with id):
- Kmart M3612 (index.test.ts:9-12): `0c 01 20 00 00 01 10 00 4d 33 36 31 32 01 11 25 36 08 58 00 ff 01 00 91 e4 10 ff ff 00 01 60 03 20` → linked, "M3612", sensor 0x25, active stage index 2, 6 enabled, 125 Hz, 88 %, discharging.
- Delux M802 (hid.test.ts:226-229): `0c 01 20 00 01 01 10 00 4d 38 30 32 25 01 00 70 25 ff 64 01 ff 01 00…` → "M802", PAW3370, active 1, 5 enabled, polling null, 100 %, charging, linked.
- INPHIC IN9 offline (hid.test.ts:518-521): `0c 01 20 00 1b 01 10 00 4d 39 30 39 34 01 00 25 36 ff 49 00 ff 00 00 00 aa ca 62 38 ff c7 67 09 6d` → "M9094", PMW3325, active 2, 6 enabled, polling null, 73 %, not linked. Online variant: payload[20]=0x01.

This is the only read command. It is safe to use as identify.

### A4. Read settings — what is and is NOT readable

Readable (from status `0x20` only):
- active DPI stage index and enabled stage count (payload[15]);
- sensor (→ DPI ladder);
- polling rate ONLY on Kmart M3612 (payload[16]); M802 and IN9 return `0xff`;
- battery %, charge state, link state, model signature.

NOT readable on any of the three (no read command exists; firmware has none):
- the six DPI stage values, polling rate (M802/IN9), LOD, debounce, sleep timer, motion wake, DPI colours, lighting, button map, macros.
- M802 doc: sending a write command (0x04–0x08) with an empty frame is treated as a WRITE, not a read. Do not probe.

How the client copes (session memory only, per client instance, lost on reconnect):
- `stages`: seeded defaults — Kmart `[400,800,1600,2400,3200,6400]`, M802 `[400,800,1600,3200,6400,12800]`, IN9 `[800,1600,2400,3200,6400,10000]`. Kmart shows DPI 0 until the first write; M802/IN9 show the seeds marked unverified (`valuesVerified:false`).
- `stagesWritten` / `stagesUncertain`: set uncertain before a 0x05 write; cleared only when the follow-up status read shows the expected stage byte. If confirmation fails, DPI is shown as 0 / no stages.
- `lastPollingRateHz` (M802/IN9; defaults 1000 M802, 500 IN9), `lastLiftOffDistance` (default "High"), `lastDebounceMs` (12), `lastSleepTimeout` (360 s), `dpiColors`, `lightingState`, `buttonMappings`.
- `clampedStageCount`: payload[15] low nibble if 1..6, else 5 for M802 / 6 otherwise.

### A5. Write settings

All writes = `kmartRequest(cmd, seq, data, write=true, chunk=0x01)` then 60 ms pause. Guards before every write: PID must be `0x5b2f`; a status read must show `linked`. No checksum. No separate apply/save: the vendor configurator flow writes and settings are applied immediately; persistence across power cycles is not documented in this repo (status read-back shows 0x05/0x07 persisted in RAM at least).

| cmd | name | data (after header) | models enabled in client |
|---|---|---|---|
| `0x05` | DPI stage table | 18 bytes, see below | all (Kmart via setDpi; M802/IN9 also per-stage/active/count) |
| `0x07` | polling | 1 byte interval: 125→`08`, 250→`04`, 500→`02`, 1000→`01` | all |
| `0x09` | lift-off | `01` = 1 mm Low, `02` = 2 mm High | M802 only |
| `0x0a` | debounce | 1 byte ms, even 0..30 | M802 only |
| `0x0b` | power | `[minutes 3..10, lightsOffWhileMoving 0/1]` | M802 (sleep); IN9 only `[06, 0/1]` |
| `0x0c` | motion wake | `00` off / `01` on | IN9 only |
| `0x06` | DPI colours | 24 bytes = 8×RGB, unused trailing slots `ff ff ff` | M802, IN9 |
| `0x08` | lighting | see A9 | M802, IN9 |
| `0x04` | button | `[index, type, b1, b2]` | M802, IN9 |
| `0x0e` | macro | chunked | M802 only |

DPI table data (`kmartDpiStagesData`, index.ts:342-370):
```ts
data = new Array(18).fill(0);
data[0] = ((activeStage0 + 1) << 4) | enabledCount;   // enabledCount 1..6, active < enabledCount
data[1] = (1 << enabledCount) - 1;                    // enabled-stage bitmask
for i in 0..stages.length-1: data[2+2i] = code & 0xff; data[3+2i] = code >> 8;  // LE u16
// data[14..17] stay 0
```
Client always sends all stages it holds (6 values); `enabledCount` comes from the device's status unless the user changes the count.
Verification after 0x05: new status read; must have `activeStage == written` and `enabledStageCount == written`, else "DPI-stage write did not persist".

Polling verification: Kmart M3612 re-reads status and requires payload[16] decoded == requested rate ("did not persist" otherwise). M802/IN9 only require `linked` after the write.

Ordering used by the client: status read (link gate) → write → (for 0x05/0x07) status read. Button writes: if no other button is known (this session) to hold Left click, first write Left click (`10 01 00`) to another button that should hold it, then the requested button.

No checksum algorithm on this protocol (the only integrity mechanism is the echoed sequence byte on reads).

### A6. Per-model limits

| | Kmart 43499755 (M3612) | Delux M800 Pro (M802) | INPHIC IN9 (M9094) |
|---|---|---|---|
| Sensor | PMW3325 `0x25` | PAW3370 `0x70` | PMW3325 `0x25` |
| DPI | 200–10000 ladder (59) | 50–19000 ladder (290) | 200–10000 ladder (59) |
| Stages | 6 (count fixed to device's) | 1–6, count editable | 1–6, count editable |
| Polling | 125/250/500/1000, readable | same, write-only | same, write-only |
| LOD | — | Low(1 mm)/High(2 mm) | gated (binary only) |
| Debounce | — | 0,2,…,30 ms | gated |
| Sleep | — | 3..10 min (180..600 s) | only 6 min observed |
| Factory defaults (client seeds) | — | stages 400/800/1600/3200/6400/12800, 1000 Hz, LOD High, 12 ms, 360 s | stages 800/1600/2400/3200/6400/10000, 500 Hz, sleep 6 min |

### A7. Battery
Status payload[17] = percent (min(100, x)); payload[18] = 0 discharging / 1 charging / 2 full (shown as 100 %). When PID 0x5b2f and not linked, report battery unknown (the byte is stale). No push notification is used.

### A8. Dangerous / avoid
- Any write on wired PID `0x5b2e` (unverified for all three models).
- Writes while receiver reports not linked.
- Command `0x0f` (IN9 doc: "candidate reset", present in vendor binary, never captured).
- Sending write commands 0x04–0x08 with empty data hoping to read (treated as writes, M802).
- Button maps that leave no button on Left click (`10 01 00`): mouse becomes unable to click; there is no read-back to detect it.
- Macro repeat modes other than `2` (finite) — client only uses `[0x90, 0x20|slot, repeat]`.
- IN9: 0x09/0x0a/0x0e and sleep values other than 6 min: present in vendor binary, unverified.
- DPI 0x05 on a sensor code other than 0x25/0x70 (unknown ladder).

### A9. Not ported here (mention only)
Lighting `0x08` (M802: `[mode, (brightIdx+1)<<4|speed, …]`, modes Off 0/Cycling 1/Breathing 2/Static 3/Neon 4/Wave 9; IN9: Off 0/Breathing Loop 2 with 7-colour palette/Static 3/Neon 4), DPI colours `0x06`, buttons `0x04` (action codes `[type,b1,b2]`: 0x10 mouse, 0x30 triple click, 0x40 DPI, 0x60 lighting, 0x70 key combo, 0x80 consumer, 0x90 macro, 0x00 disabled), macros `0x0e` (3 bytes/event, 25 bytes per chunk, chunk byte `(index<<4)|total`, data `[slot, …events]`).

### A10. Test vectors (settings paths)
1. Status request — `src/kmart/index.test.ts:14-18`: `kmartRequest(0x20, 0)` → payload `01 20 00 00 00 00 00 …` (32 B). With seq 0x1b (`src/drivers/kmart/hid.test.ts:544-548`): full `0c 01 20 00 1b 00 … 00` (33 B).
2. Polling write — `src/kmart/index.test.ts:20-22`: `kmartRequest(0x07, 0xd0, [0x01], true)` → `01 07 00 d0 01 01 01 00`. IN9 captured (hid.test.ts:549-565): `0c 01 07 00 1c 01 01 01 …` (1000 Hz), `… 1d 01 01 04` (250), `… 1e 01 01 08` (125), `… 1f 01 01 02` (500).
3. DPI table PMW3325 — `src/kmart/index.test.ts:54-57`: stages `[400,800,1600,2400,3200,6400]`, active index 2, 6 enabled → data `36 3f 03 00 07 00 0f 00 17 00 1f 00 34 00 00 00 00 00`. Kmart client write after setDpi(1200) on stage 2 (`hid.test.ts:150`): payload[4..19] = `01 12 36 3f 03 00 07 00 0b 00 17 00 1f 00 34 00`.
4. DPI table IN9 captured — `hid.test.ts:584-592`: 5 enabled, active 2: `0c 01 05 00 24 01 12 35 1f 07 00 0f 00 17 00 1f 00 34 00 3b 00 00…`; 6 enabled: `0c 01 05 00 25 01 12 36 3f 07 00 0f 00 17 00 1f 00 34 00 3b 00 00…`.
5. DPI table PAW3370 (M802) — `hid.test.ts:294-295`: `[400,800,1600,3200,6400]`, active 1, 5 enabled → `25 1f 07 00 0f 00 1f 00 3f 00 7f 00`; client write `hid.test.ts:324` after setDpiStageValue(1,1250): payload[4..15] `01 12 25 1f 07 00 18 00 1f 00 3f 00`.
6. Power / LOD / debounce — `hid.test.ts:575-583` IN9 `0c 01 0b 00 22 01 02 06 01 …` (6 min, lights-off on) / `0c 01 0b 00 23 01 02 06 00 …`; M802 `hid.test.ts:338-345`: LOD Low → cmd 0x09 len 1 data `01`; debounce 8 → cmd 0x0a len 1 data `08`; sleep 360 s → cmd 0x0b len 2 data `06 00`. Motion wake (`hid.test.ts:566-574`): `0c 01 0c 00 20 01 01 00 …` / `0c 01 0c 00 21 01 01 01 …`.

### A11. Capture agreement / gaps
- Agreement: IN9 frames in hid.test.ts are byte-for-byte captures of vendor configurator v1.1.5 and the codec reproduces them. M802 status from live hardware; M802 framing cross-checked with `xb-bx/m800-pro-driver` and `DarkModeBR/M800Control`. Kmart status & DPI/polling from hardware via receiver.
- IN9 doc: stage byte `0x36`→`0x35`→`0x36` read-back after disabling/enabling stage 6 confirmed.
- Unproven: wired PID for all models; Bluetooth; persistence after power cycle; M802 0x06/0x08/0x09/0x0a/0x0b/0x0e marked "write-only" (exercised by app, not independently measured); payload[12..13] meaning; IN9 junk bytes 21..31; Kmart polling write verified, M802/IN9 cannot be verified.
- Slight doc wording issue: the docs label link byte as "byte 21"/"byte 2/3" in full offsets; code uses payload offsets 20 and 2. Test `index.test.ts:39-40` sets full[3]=0x02 and full[0x15]=0x00 for "asleep" (= payload 2 and 20). Consistent.

---------------------------------------------------------------------------
## PART B: Delux OEM 0x1d57 (Xenta/Beken "X11-style" firmware)

Files: `src/delux/index.ts`, `src/drivers/delux/hid.ts`, `src/compx/x11-dpi.ts`
(DPI codec, shared with Attack Shark X11), test `src/drivers/delux/hid.test.ts`,
`captures/delux-m600-pro/*`, `docs/delux-m600-pro-testing.md`.

### B1. Device matching

| PID | Model | Strings | Claimed by |
|---|---|---|---|
| `0xfa60` | Delux M800 Mini (wireless receiver) | must contain word "delux" | DeluxHidClient |
| `0xfa60` | Delux M600 Pro receiver | `Beken` / `2.4G Wireless Device` | NOT Delux client: AttackSharkHidClient X11 path; renamed "Delux M600 Pro (Wireless)" once a receiver message carries model id `0x20` |
| `0xfa55` | Delux M800 Mini (wired) | must contain "delux" | DeluxHidClient (native only, see below) |
| `0xfa71` | Delux M600 Pro wired (PAW3395) | `Beken` / `USB Gaming Mouse` | DeluxHidClient by PID alone ("unbranded") |

FA61: does NOT appear in the Delux code. In this repo `1d57:fa61` is listed only in the Attack Shark driver as "Attack Shark mouse (wired)" (R1 wired, and X3 wired: `src/drivers/attackshark/hid.ts:315-322`, `docs/attackshark-x3-testing.md`). No "Inno X2" appears anywhere. So nothing here contradicts or adds to the target app's FA61 (Inno X2) detection; do NOT route FA61 into this Delux path (the R1 uses a different DPI step map).

`isSupported` (hid.ts:141-155):
```ts
if (vid !== 0x1d57) return false;
if (pid === 0xfa71)                                   // unbranded set
  return collections.length === 0                     // native
      || exposesConfigChannel(dev)                    // some top-level collection (recursively) declares
                                                      //   feature reports 0x04 AND 0x06
      || rebuiltConfigChannel(dev);                   // some collection usagePage 0x0b declaring NO
                                                      //   input/output/feature reports at all (Bridge/Windows rebuild)
if (!{0xfa60,0xfa55,0xfa71}.has(pid) || !/\bdelux\b/i.test(productName)) return false;
if (collections.length === 0) return true;            // native
return pid === 0xfa60 && collections.some(c => c.usagePage === 0x0c);  // WebHID: consumer collection, status only
```
Registry: brand "Delux", score 6 (registry.ts:223). An `fa60` named "2.4G Wireless Device" goes to Attack Shark (hid.test.ts:99-101).

Settings reachable (`settingsReachable`, hid.ts:168-172): native (no collections) always; via WebHID only for `0xfa71` with the 0x0b config channel declared or rebuilt. M800 Mini through WebHID = status only.

USB shape (M600 Pro, both paths, 4 interfaces): IF0 boot keyboard; IF1 boot mouse; IF2 = system control `0x01/0x80` (report 1), consumer `0x0c/0x01` (report 2), `0x0a/0x00` input report 3 (battery/receiver messages), `0x0b/0x00` config with feature reports `0x04` (51 B), `0x05`–`0x0c`, `0x10`, `0x22`–`0x2e`, `0xa0`; IF3 keyboard bitmap. Windows splits IF2 into `&col01..&col04`; config = `&col04` (feature caps length 262), battery = `&col03` (input length 5). Chrome/Windows cannot see col03/col04.

Verified flags: M600 Pro wired fa71 polling + DPI writes measured on Linux hidraw and via Bridge on Windows; M600 Pro receiver (Attack Shark path) verified. M800 Mini: NO hardware in the repo; its branch is inferred from the X11 community driver.

### B2. Transport
- Feature reports on IF2 config collection (`0x0b/0x00`). Polling report id `0x06`; DPI report id `0x04`.
- Polling payload: 8 bytes (9 with id). DPI payload: 51 bytes (52 with id) when wired (`!isWireless()`), 55 bytes (56 with id) when wireless. `isWireless()` = PID `0xfa60` or product name matches `/receiver|dongle|wireless|2\.4g/i`. (The M600 Pro descriptor declares 51 on BOTH paths; the X11 path sizes by the descriptor. The Delux client hard-codes by wired/wireless.)
- Byte 1 of the DPI report is `0x38` (56) even in the 52-byte form; the device accepts it.
- Timing: Delux client waits 300 ms after each write (`CMD_DELAY_MS`), not inside the queue. Capture evidence: on the 2.4 GHz receiver two config writes 0.4–0.5 s apart FROZE the link until replug; 1, 2, 3 s gaps were fine. The X11 path enforces ≥ 1000 ms between receiver writes per PID. RECOMMEND ≥ 1 s spacing for any receiver write in a port. Wired writes need no pacing.
- Reply matching: none for writes in the Delux client. The receiver answers each write within ~10–20 ms with input report 3: `03 <model> 50 00 <reportId>` (e.g. `03 20 50 00 06` = success for report 0x06). Undocumented variants seen: `03 20 f0 ff 04`, `03 20 f0 ff 05`, `03 20 01 00 ff`, `03 20 09 00 fc`. The ack is NOT a safe-to-write-again signal.
- Receiver asleep/linked: no explicit link query; battery/receiver messages only arrive while the mouse is paired and awake.

### B3. First read-only request on connect
The Delux client sends nothing on connect for wired or WebHID. Identity is product string + PID + collections. Only for native + wireless it does `GET_FEATURE 0x04` (see B4).

Facts from captures (M600 Pro, `captures/delux-m600-pro/get-feature.txt`):
- `GET_FEATURE` of every declared report (0x04…0x2e) TIMES OUT (~5 s each, ETIMEDOUT) unless unlocked first. Avoid on connect.
- `GET_FEATURE 0xa0` (8 B incl. id) answers immediately `a0 00 00 00 00 00 00 00` (locked) — this is the only harmless, instant, read-only probe observed; after an unlock it reads `a0 01 …`.
- Passive identify (no request): listen on input report `0x03`: `03 <modelId> <event> <p1> <p2>` (5 B incl. id). Model id `0x20` = Delux M600 Pro, `0x55` = Attack Shark X11; doc notes a community table listing Delux M800 Mini as `0x2b` (unverified). On Windows via Bridge the message arrives as report `0x00` with 5 bytes `03 20 40 01 4c`.
Recommended port identify: PID/string match + optionally `GET_FEATURE 0xa0` → expect first byte `0xa0`.

### B4. Read settings / write-only state
Polling: never read back (no read path in the client). The capture shows a one-off read via the documented unlock (`SET_FEATURE a0 [06 09 00 01 00 00 00]` → `GET 0x06` → `06 0b 01 01 fe …`, byte 3 rate code, byte 4 complement) but the same unlock for 0x04 (`a0 04 34 00 01 00 00 00`) returned EPIPE. Not used by the Delux driver.

DPI read (only when native AND wireless, `readDpiState` hid.ts:402-416): `GET_FEATURE 0x04`, decode with `decodeX11DpiReport`; on throw or invalid, keep cache. No 0xa0 unlock first — on M600-type firmware this will time out (5 s); unverified for M800 Mini.

`decodeX11DpiReport` (x11-dpi.ts:232-277): accepts full (`04 38 01 …`) or id-stripped (`38 01 …`, re-prefixed). Needs length ≥ 52, [0]=0x04, [1]=0x38, [2]=0x01, checksum ok. Per stage i: byte [8+i]; table chosen by mask bit ([6]>>i&1) and high flag ([16+i]==1): both→20100–22000 reverse, mask only→12100–20000, high only→10100–12000, neither→50–10000; fallback to low table; undecodable byte on an ENABLED stage ([5] bit i) → invalid, on disabled → 0. activeStage = clamp([24],1,6). angleSnap = ([3]&0x0f)==1; ripple = ([4]&0x0f)==1; motionSync = [4]&0x10.

Write-only state kept in JS memory, MODULE-LEVEL maps keyed by PID (survive client re-creation, lost on app restart):
- `dpiStates[pid]` = { stages (default `[800,1600,2400,3200,5000,22000]`), activeStage (1-based, default 2), angleSnap false, rippleControl true }. Every DPI-family write rebuilds the WHOLE report from this cache (no `base`), so stage colours/unused bytes revert to factory values each write.
- `runtimeStates[pid]` = { pollingRateHz default 1000, batteryPercent, batteryAt }.
- What is truly readable: nothing for wired/WebHID; DPI report only on native wireless (if firmware answers); battery via push.

### B5. Write settings

Polling (hid.ts:317-333), report `0x06`, payload 8 B:
```
09 01 <code> <0xff-code> 00 00 00 00     code: 125→08, 250→04, 500→02, 1000→01
```
Full: `06 09 01 08 f7 00 00 00 00` (125 Hz). Integrity = complement byte.

DPI (`buildX11DpiReport`, x11-dpi.ts:165-224), built as 56 B full buffer then truncated to 52 for wired; send `buffer[1..]` as payload of report 0x04.

| full off | value |
|---|---|
| 0 | `0x04` report id |
| 1 | `0x38` |
| 2 | `0x01` |
| 3 | low nibble: angle snap (1 on / 0 off); high nibble kept from base (0 without base) |
| 4 | low nibble: ripple control (1 on); bit 4 motion sync (only if set explicitly) |
| 5 | enabled-stage mask (default `0x3f`) |
| 6 | page mask: bit i = 1 if stage i DPI > 12000 |
| 7 | mirror of [6] |
| 8..13 | DPI byte per stage 1..6 (table below) |
| 14, 15 | stages 7/8 unused, 0 |
| 16..21 | high flag per stage: `01` if DPI in 10100–12000 or 20100–22000, else `00` |
| 22, 23 | 0 |
| 24 | active stage, 1-based |
| 25..48 | stage colour block; factory fill (no base): [25]=ff [29]=ff [33]=ff [34]=ff [35]=ff [38]=ff [39]=ff [40]=ff [42]=ff [43]=ff [44]=40 [46]=ff [47]=ff [48]=ff, rest 0 (reads as 8×RGB: ff0000, 00ff00, 0000ff, ffff00, 00ffff, ff00ff, ff4000, ffffff — interpretation, not stated in code) |
| 49 | `0x02` (factory, meaning unknown) |
| 50, 51 | checksum, BIG-endian u16 |
| 52..55 | 0 (wireless 56-B form only) |

Checksum:
```ts
sum = 0; for (i = 3; i <= 49; i++) sum = (sum + buf[i]) & 0xffff;   // buf includes id at [0]
buf[50] = sum >> 8; buf[51] = sum & 0xff;
```
Worked example (hid.test.ts:242-248 / writes.json "all400"): bytes 3..49 = `00 3f 00 00` + six `09` + `01` + thirteen `ff` + `40` + `02` → 0x3f + 6·0x09 + 0x01 + 13·0xff + 0x40 + 0x02 = 63+54+1+3315+64+2 = 3499 = `0x0dab` → [50]=`0d`, [51]=`ab`. ("all1600" → `0e53`, "restore" → `0f67`; both re-verified.)

DPI value → byte: `nearestX11Dpi(dpi)` = clamp(round(dpi), 50, 22000), then the smallest table value ≥ target. Values: 50–10000 step 50, 10100–22000 step 100 (320 entries). Map:
```
50=01 100=02 150=03 200=04 250=05 300=06 350=08 400=09 450=0a 500=0b 550=0c 600=0e 650=0f 700=10 750=11 800=12 850=13 900=15 950=16 1000=17 1050=18 1100=19 1150=1b 1200=1c 1250=1d 1300=1e 1350=1f 1400=20 1450=22 1500=23 1550=24 1600=25 1650=26 1700=27 1750=29 1800=2a 1850=2b 1900=2c 1950=2d 2000=2f 2050=30 2100=31 2150=32 2200=33 2250=34 2300=36 2350=37 2400=38 2450=39 2500=3a 2550=3b 2600=3d 2650=3e 2700=3f 2750=40 2800=41 2850=43 2900=44 2950=45 3000=46 3050=47 3100=48 3150=4a 3200=4b 3250=4c 3300=4d 3350=4e 3400=4f 3450=51 3500=52 3550=53 3600=54 3650=55 3700=57 3750=58 3800=59 3850=5a 3900=5b 3950=5c 4000=5e 4050=5f 4100=60 4150=61 4200=62 4250=63 4300=65 4350=66 4400=67 4450=68 4500=69 4550=6b 4600=6c 4650=6d 4700=6e 4750=6f 4800=70 4850=72 4900=73 4950=74 5000=75 5050=76 5100=77 5150=79 5200=7a 5250=7b 5300=7c 5350=7d 5400=7f 5450=80 5500=81 5550=82 5600=83 5650=84 5700=86 5750=87 5800=88 5850=89 5900=8a 5950=8b 6000=8d 6050=8e 6100=8f 6150=90 6200=91 6250=93 6300=94 6350=95 6400=96 6450=97 6500=98 6550=9a 6600=9b 6650=9c 6700=9d 6750=9e 6800=9f 6850=a1 6900=a2 6950=a3 7000=a4 7050=a5 7100=a7 7150=a8 7200=a9 7250=aa 7300=ab 7350=ac 7400=ae 7450=af 7500=b0 7550=b1 7600=b2 7650=b3 7700=b5 7750=b6 7800=b7 7850=b8 7900=b9 7950=bb 8000=bc 8050=bd 8100=be 8150=bf 8200=c0 8250=c2 8300=c3 8350=c4 8400=c5 8450=c6 8500=c7 8550=c9 8600=ca 8650=cb 8700=cc 8750=cd 8800=cf 8850=d0 8900=d1 8950=d2 9000=d3 9050=d4 9100=d6 9150=d7 9200=d8 9250=d9 9300=da 9350=db 9400=dd 9450=de 9500=df 9550=e0 9600=e1 9650=e3 9700=e4 9750=e5 9800=e6 9850=e7 9900=e8 9950=ea 10000=eb
10100=76 10200=77 10300=79 10400=7a 10500=7b 10600=7c 10700=7d 10800=7f 10900=80 11000=81 11100=82 11200=83 11300=84 11400=86 11500=87 11600=88 11700=89 11800=8a 11900=8b 12000=8d
12100=8e 12200=8f 12300=90 12400=91 12500=93 12600=94 12700=95 12800=96 12900=97 13000=98 13100=9a 13200=9b 13300=9c 13400=9d 13500=9e 13600=9f 13700=a1 13800=a2 13900=a3 14000=a4 14100=a5 14200=a7 14300=a8 14400=a9 14500=aa 14600=ab 14700=ac 14800=ae 14900=af 15000=b0 15100=b1 15200=b2 15300=b3 15400=b5 15500=b6 15600=b7 15700=b8 15800=b9 15900=bb 16000=bc 16100=bd 16200=be 16300=bf 16400=c0 16500=c2 16600=c3 16700=c4 16800=c5 16900=c6 17000=c7 17100=c9 17200=ca 17300=cb 17400=cc 17500=cd 17600=cf 17700=d0 17800=d1 17900=d2 18000=d3 18100=d4 18200=d6 18300=d7 18400=d8 18500=d9 18600=da 18700=db 18800=dd 18900=de 19000=df 19100=e0 19200=e1 19300=e3 19400=e4 19500=e5 19600=e6 19700=e7 19800=e8 19900=ea 20000=eb
20100=eb 20200=76 20300=76 20400=77 20500=77 20600=79 20700=79 20800=7a 20900=7a 21000=7b 21100=7b 21200=7c 21300=7c 21400=7d 21500=7d 21600=7f 21700=7f 21800=80 21900=80 22000=81
```
(10100–12000 reuse the 5050–6000 bytes with high flag; 12100–20000 reuse 6050–10000 bytes with page-mask bit; 20100–22000 set both.)

Ordering per control (all rebuild and send the full report): setDpi (active stage value), setActiveDpiStage, setDpiStageValue, setAngleSnapping, setRippleControl → update cache → build → SET_FEATURE 0x04 → 300 ms. Polling → SET_FEATURE 0x06 → 300 ms → cache. No apply/save command; persistence across power cycles untested. First 0x04 write of a receiver session once had no effect (cause unknown).

### B6. Limits
- DPI 50–22000 (PAW3395 rated 26000, untested above 22000). 6 stages, count not editable (mask fixed 0x3f).
- Polling 125/250/500/1000 Hz only (measured 126/502/978 wired, 126/500/1002 receiver).

### B7. Battery
Delux client listens for input report `0x03`; data (id stripped) must be `55 40 01 <pct>`, pct ≤ 100 → Discharging. Cached per PID; expires after 10 min; on first status read of a wireless device with a >30 s old cache it waits up to 2.5 s for a fresh packet. The M600 Pro sends `03 20 40 01 <pct>` (model 0x20) — NOT recognised by the Delux client's parser (handled on the Attack Shark path instead). Wired: no battery packets.

### B8. Dangerous / avoid
- Back-to-back receiver writes < 1 s apart: link freeze requiring receiver replug (capture-proven at 0.4–0.5 s).
- `GET_FEATURE` of 0x04…0x2e without unlock: 5 s timeout each (blocks I/O).
- `SET_FEATURE a0 04 34 00 01 …` (unlock for 0x04): EPIPE / stall. R1-style `a0 06 00 01 …` stalled the receiver.
- Routing FA61 or unknown 1d57 PIDs into this DPI codec (R1 uses a different step map).
- Undeclared feature reports 0x05, 0x07–0x0c, 0x10, 0x22–0x2e: no captures for this firmware.

### B9. Not ported (mention only)
Lift-off, debounce, sleep, lighting (report 0x05 power/lighting codec and 0x08 buttons/macros exist for the Attack Shark X11 in `src/compx/x11-config.ts`, untested on Delux); no packets captured for Delux.

### B10. Test vectors (`src/drivers/delux/hid.test.ts`)
1. Polling 500 Hz, line 120-124: report `0x06`, payload `09 01 02 fd 00 00 00 00`.
2. Polling 125 Hz wired M600 Pro, line 232-236 (and 282-286): `09 01 08 f7 00 00 00 00`.
3. All polling codes, line 300-307: payload `09 01 <code> <0xff-code> 00 00 00 00` for 125→08, 250→04, 500→02, 1000→01; 2000 Hz rejected.
4. DPI all six stages 400, active 1, ripple off, wired (51-byte payload), line 238-248:
   `38 01 00 00 3f 00 00 09 09 09 09 09 09 00 00 00 00 00 00 00 00 00 00 01 ff 00 00 00 ff 00 00 00 ff ff ff 00 00 ff ff ff 00 ff ff 40 00 ff ff ff 02 0d ab`
5. DPI clamp, line 134-143: setDpi(26000) → 22000, written report decodes with active stage = 22000.
6. Full-control round trip, line 311-329: setDpiStageValue(2,3200), setActiveDpiStage(2), angle on, ripple off → four 51-byte writes; last decodes stage3=3200, active 3, angleSnap true, ripple false.
Extra (capture only, writes.json): "all1600" `… 25 25 25 25 25 25 … 01 … 02 0e 53`; "restore" `04 38 01 00 00 3f 20 20 12 25 38 4b 75 81 00 00 00 00 00 00 00 01 00 00 02 ff … 02 0f 67` (stages 800/1600/2400/3200/5000/22000, active 2, ripple off).

### B11. Capture agreement / gaps
- Agreement: test vector 4 is byte-identical to writes.json "all400" (minus id); all three captured checksums recompute correctly. Polling frames identical to captures and measured on hardware.
- Measured DPI ratio 400→1600: 3.5–3.8 (expected 4) — accepted as working.
- Disagreements/caveats: Delux client sizes the DPI report by wired/wireless (56 B on fa60) while M600 Pro declares 51 B on both paths (handled by the X11 path, not this client). Delux battery parser only accepts model 0x55, which neither the M600 Pro (0x20) nor, per a community table, the M800 Mini (0x2b) would send — likely dead code for real Delux units. Native wireless `GET_FEATURE 0x04` without unlock contradicts the M600 Pro capture (timeouts).
- Unproven: everything about the M800 Mini (no unit tested), persistence, 0xa0 unlock semantics, DPI > 22000, receiver-path first-write loss.

