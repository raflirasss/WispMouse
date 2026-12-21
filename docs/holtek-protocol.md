# Holtek family (VID 0x04D9): Redragon, UtechSmart Venus, Fater

> Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253. The wire facts below were re-derived from that code and its docs/tests; nothing here was measured on hardware by Wispmouse unless a line says so.

## What Wispmouse does with it

`driver/holtek.rs` on the shared engine `driver/budget.rs`. Settable with read-back and rollback: Redragon Holtek mice (04D9:FC4D / FC5E / FC5F / FC61 / FC7A, page 0xFFA0: DPI, lift-off, polling) and UtechSmart Venus (FC55: DPI, polling). Fater (A09F, page 0xFF00) is detected only. An unlisted PID on page 0xFFA0 is claimed only when its read-only identify answer carries the 0x60 base (M808 / M901 / M908 family) and then gets basic caps (DPI 200..6200 step 100, polling, lift-off) with `verified: false`. `F1 00 00` (reset) and leaving `F5 00` open are never sent; writes are limited by a whitelist.

## Sources (OpenMouse mouse-protocol, AGPL-3.0, commit 7f0c253)

`src/redragon/{holtek,m612,m724,m808,m901,m908}.ts`, `src/utechsmart/venus.ts`, `src/fater/index.ts`, `src/drivers/redragon/hid.ts`, `src/drivers/utechsmart/hid.ts`, `src/drivers/fater/hid.ts`.

---

## Protocol notes

Source: OpenMouse `mouse-protocol` @ 7f0c253 (AGPL-3.0), read-only. All file:line references are relative to
that repo root. Three independent protocols live under VID 0x04D9:

| Client | PIDs | Usage page | Transport |
|---|---|---|---|
| A. Redragon Holtek (`RedragonHidClient`) | FC4D, FC5E, FC5F, FC61, FC7A | 0xFFA0 / 0x01 | feature report 2 (16 B incl. id), flat memory `F2`/`F3` |
| B. UtechSmart Venus MMO (`UtechsmartVenusHidClient`) | FC55 | 0xFFA0 / 0x01 | same `F2`/`F3` framing, plus feature report 3 (64 B) for long reads |
| C. Fater MCR-9000B (`FaterHidClient`) | A09F | 0xFF00 | unnumbered 8-byte feature report with checksum (unrelated framing) |

All three are matched by exact VID+PID; no two clients share a PID (registry `src/drivers/registry.ts:154-171`).
Byte order everywhere: addresses are little-endian u16 (`lo, hi`). No multi-byte values otherwise.

---------------------------------------------------------------------------------------------------

## A. Redragon Holtek (RDCfg OEM family)

Files: `src/redragon/holtek.ts` (transport + shared layout), `src/redragon/{m612,m724,m808,m901,m908}.ts`
(per-model codecs), `src/redragon/index.ts` (catalogue), `src/drivers/redragon/hid.ts` (client).

### A1. Device matching

`RedragonHidClient.isSupported` (`src/drivers/redragon/hid.ts:111-115`):
1. `vendorId == 0x04D9`
2. `productId` in `REDRAGON_PRODUCT_IDS` (keys of `REDRAGON_PRODUCTS`, `src/redragon/index.ts:20`)
3. Some collection, searched recursively through `children`, has `usagePage == 0xFFA0 && usage == 0x01`
   AND declares a feature report with `reportId == 2` (`hasConfigCollection`, hid.ts:69-75).

Interface: USB interface 2 (MI_02). IF0 = boot mouse, IF1 = boot keyboard, IF2 = consumer control (report 1) +
vendor `0xFFA0:0x01` with feature reports 2 (15 data B), 3 (63 data B), 4-6 (macros), input reports 7-8.
On Windows the M908 shows the vendor collection as `Col02` (consumer is `Col01`). WebHID filter used:
`{vendorId:0x04d9, productId, usagePage:0xffa0, usage:0x01}` (`src/drivers/vendors.ts:463`).

| PID | Model / name | `verified` | maxDpi (catalogue) | stages | reply byte-3 base |
|---|---|---|---|---|---|
| 0xFC7A | M724 "K1NG 1K" | true | 12400 | 5 | 0x32 |
| 0xFC61 | M612 "Predator M612" (bcdDevice 1.10; NOT the M612 PRO 3554:F55E) | true | 8000 | 5 | 0x32 |
| 0xFC5E | M901 "M901 Perdition" (M901-K-2 "Perdition4") | true | 12400 | 5 | 0x60 |
| 0xFC4D | M908 "M908 Impact" (bcdDevice 0x0152) | true | 12400 | 5 | 0x60 |
| 0xFC5F | M808 "M808 Storm" (M808W-RGB, bcdDevice 0x0120) | true | 6200 | 5 | 0x60 |

Models are told apart ONLY by PID (`REDRAGON_MODELS.get(productId)`, hid.ts:101). The per-model differences are:
DPI table, reply-header base (0x32 vs 0x60), lift-off support (M724 only), buttons/lighting layout.
All are `transport: "wired"`.

### A2. Transport

- HID **feature reports**, report id **2**, **16 bytes including the id byte** (15 data bytes), zero padded.
  WebHID: `sendFeatureReport(2, frame[1..16])`. hidapi: `send_feature_report([0x02, ...15 bytes])`.
- Reads: send the `F2` request with SET_FEATURE(2), then GET_FEATURE(2). The answer may come back with or
  without the leading report id (the decoder accepts both: it strips byte 0 only if `answer[0]==0x02 && answer[1]==0x08`).
- **No checksum**, no ACK for writes. Malformed frames STALL the endpoint. A write session (`F5 00`) left open
  hangs the interface until replug (`holtek.ts:13-14`), so always close with `F5 01` (client uses try/finally).
- Timing: the client sleeps **30 ms after every SET_FEATURE** (reads and writes alike; `WRITE_DELAY_MS`,
  hid.ts:42; RDCfg itself gaps writes ~8-18 ms). GET_FEATURE is issued right after that sleep. No retries.
- Matching: strictly one outstanding request; all operations are serialized through a promise queue. Reply is
  validated by header (below), not by sequence number.
- Max 8 data bytes per read or write frame (`REDRAGON_MAX_TRANSFER`). Longer ranges are split into 8-byte reads.
- Reads work with or without the `F5` bracket; the client reads without it (no session during status polling).
- After an answer is consumed, a plain GET_FEATURE(2) returns the bare 8-byte header `02 08 .. .. 00 00 FA FA`
  (M612 doc). Not used by the client.

Frame builders (`holtek.ts:75-151`, full 16-byte frames, report id at [0]):

```
write   02 F3 addrLo addrHi len 00 00 00 d0..d(len-1) 00...     (1 <= len <= 8, data starts at byte 8)
read    02 F2 addrLo addrHi len 00 00 ... 00
answer  02 08 addrLo BASE+addrHi len 00 FA FA d0..d(len-1) ...  (BASE = 0x32 on M612/M724, 0x60 on M808/M901/M908)
commit  02 F1 02 code 00 ... 00
session 02 F5 00 00 ... (open)    02 F5 01 00 ... (close)
```

Read-answer validation, `redragonDecodeRead` (holtek.ts:111-132), with `body` = answer minus report id:

```ts
if (body.length < 7 + length || body[0] !== 0x08 || body[1] !== (address & 0xff) ||
    body[2] !== addressBase + (address >> 8) || body[3] !== length ||
    body[5] !== 0xfa || body[6] !== 0xfa) throw ...
return body.slice(7, 7 + length);
```
(body[4] is not checked; observed 0x00.)

Commit codes (`REDRAGON_COMMIT_CODES = [0x04, 0x01, 0x02, 0x08, 0x10]`, holtek.ts:54). Meaning per RDCfg:
01 profile, 02 DPI, 04 lighting, 08 polling and lift-off, 10 "after the active stage". A write without its commit
is stored but only takes effect after replug/boot. The client sends the whole block, in that order, after every write.

### A3. First read-only request on connect (identify)

`readStatus()` → `readSettings()` → `readActiveProfile()`: an F2 read of 1 byte at **0x002C**:

```
SET_FEATURE  02 F2 2C 00 01 00 00 00 00 00 00 00 00 00 00 00
(30 ms)
GET_FEATURE(2) → 02 08 2C 32 01 00 FA FA pp ...   M612 / M724
             or 02 08 2C 60 01 00 FA FA pp ...   M808 / M901 / M908  (M808 doc quotes exactly `02 08 2c 60 01 00 fa fa 00`)
```
`pp` = active profile 0-4; client rejects `pp >= 5`. The client knows BASE from the PID; to use this as a
protocol-family probe, accept either 0x32 or 0x60 in byte 3 (with id) and require `08`, the echoed `2C`, `01`,
`FA FA`. The vendor apps never use F2 (it was found via dokutan/mouse_m908), but all five units answer it.

### A4. Read settings

Memory map (p = profile 0-4). The code uses "profile base" = 0x42/0x102/...; RDCfg/doc tables use 0x40/0x100/...
(two bytes earlier). Both describe the same addresses.

| Address | Len | Meaning | Client uses |
|---|---|---|---|
| `0x0020 + 2p` | 1 | scroll speed (written by RDCfg via report 3, see A9) | no |
| `0x002A` | 2 | lift-off `[level, 00]`, 0 low, 1 medium, 2 high (M724 only, `liftOffAddress`) | M724 |
| `0x002C` | 2 | active profile `[p, 00]` | yes |
| `0x0032 + 2p` | 2 | polling `[code, 00]`, code = 1000/Hz | byte 0 |
| `0x003C` | 1 | enabled-stage mask (`1f` on M612/M724/M908, `ff` on M901) | no |
| base(p) - 2 (`0x40,0x100,0x1B0,0x260,0x310`) | 1 | `05` in every dump (stage count; Venus decodes it as such) | no |
| base(p) = `0x42,0x102,0x1B2,0x262,0x312` | 1 | active DPI stage 0-4 | yes |
| base(p) + 2 + 6n, n=0..4 | 5 | stage n `[enabled, x, xRange, y, yRange]` | x, xRange |
| button base `0x80,0x140,0x1F0,0x2A0,0x350` | 2 | button slot count (u16 LE; M724 `0a 00`, M908 `14 00`, M901 `18 00`) | no |
| button base + 2 (`0x82,0x142,0x1F2,0x2A2,0x352`) + offset | 4 | button slot | yes (not porting) |
| `0x0446` | 2 | M612 global lighting effect selector `[bit, 00]` | M612 |
| `0x0448 + 8p` | 8 | lighting block (M724/M808/M908); on M612 the blocks at 0x448..0x468 are per-effect, not per-profile | yes (not porting) |

Profile bases are NOT evenly spaced (0x42→0x102 is +0xC0, then +0xB0 each); they come from RDCfg's table at
`0x49f7c0` and match all four memory dumps. Use the table, not a stride.

Sequence the client sends in `readStatus` (hid.ts:133-182, 459-476), every item an F2 read + GET:
1. `0x002C` len 1 → profile p (reject ≥5)
2. `base(p)` len 1 → active stage (reject ≥5)
3. five reads, `base(p)+2+6n` len 5 → `dpi = model.dpi.decode(slot[1], slot[2])` (only X is decoded; enabled byte ignored)
4. `0x0032+2p` len 1 → polling code; must be one of 01/02/04/08 else error
5. M724 only: `0x002A` len 1 → lift-off level (0/1/2 else null)
6. then buttons (ranged 8-byte reads of the button area) and lighting (not porting)

Polling (`holtek.ts:56-63`): `{1000: 0x01, 500: 0x02, 250: 0x04, 125: 0x08}`; rates offered `[125, 250, 500, 1000]`.

**DPI encoding — M724 / M901 / M908 / M808 ("0xCFF" table, `src/redragon/m724.ts:18-48`)**

```ts
const M724_CODES = [ // code for (i+2)*100 DPI, i = 0..60 (200..6200)
  4, 6, 9, 11, 13, 15, 18, 20, 22, 24, 27, 29, 31, 33, 36, 38, 40, 43, 45, 47,
  49, 52, 54, 56, 58, 61, 63, 65, 67, 70, 72, 74, 77, 79, 81, 83, 86, 88, 90, 92,
  95, 97, 99, 102, 104, 106, 108, 111, 113, 115, 117, 120, 122, 124, 127, 129, 131, 133, 135, 138,
  140];
LABELS = 200..6200 step 100 (61 values), then 6400..12400 step 200 (31 values)  // 92 labels
encode(dpi): label = nearest LABEL (ties → lower; reject dpi < 200 or > 12400 or non-integer)
  label <= 6200 ? {value: M724_CODES[label/100 - 2], range: 0}
                : {value: M724_CODES[label/200 - 2], range: 1}     // range 1 doubles
decode(value, range): scale = range==1 ? 2 : 1
  i = M724_CODES.indexOf(value); if (i >= 0) return (i+2)*100*scale
  else return round(value*scale*400/9 / 10)*10                     // fallback, never written by RDCfg
```
M808 uses the same codec but labels/encode capped at 6200 (`src/redragon/m808.ts:20-31`); M901/M908 identical
to M724 except the error text. Step shown in UI: 100.

**DPI encoding — M612 (`src/redragon/m612.ts:50-106`)**: 146 slider positions, 500-8000:
```
position p 0..92  → value = 14 + p, range 0
position p 93..145 → value = p - 39, range 1
decode(value, range): pos = range==0 ? value-14 : range==1 ? value+39 : -1
  if (range==0 ? pos<93 : pos>=93) && 0<=pos<146 → LABELS[pos]
  else round(value*(range==1?2:1)*4000/106 / 10)*10
encode(dpi): nearest label (ties → lower), reject outside 500..8000
```
Labels (index = position):
```
500,570,600,640,680,700,760,800, 830,870,900,950,980,1000,1060,1100, 1140,1170,1200,1250,1300,1330,1360,1400,
1440,1480,1500,1550,1600,1630,1670,1700, 1740,1780,1800,1860,1900,1930,1970,2000, 2050,2090,2100,2160,2200,2240,2280,2300,
2350,2400,2430,2470,2500,2540,2580,2600, 2660,2700,2730,2770,2800,2850,2880,2900, 2960,3000,3040,3070,3100,3150,3200,3230,
3260,3300,3340,3380,3400,3450,3500,3530, 3570,3600,3640,3680,3700,3760,3800,3830, 3870,3900,3950,3990,4000,4100,4180,4250,
4330,4400,4480,4560,4630,4700,4780,4860, 4940,5000,5100,5160,5240,5300,5400,5470, 5540,5600,5700,5770,5850,5900,6000,6080,
6150,6230,6300,6380,6460,6530,6600,6680, 6760,6840,6900,7000,7060,7140,7200,7300, 7370,7440,7500,7600,7670,7750,7800,7900,
7980,8000
```
(labels are the vendor's rounded values read off the GUI; step shown 10).

X/Y: slot is `[enabled, x, xRange, y, yRange]`; the client decodes X only and always writes Y = X. Note the
M808 fake (seeded "with the values read from the M808") and every Venus dump hold Y bytes = 0 (see A11).

Not present: LOD on non-M724 models, debounce, angle snapping, motion sync, ripple. Stage count is fixed at 5
(`countEditable: false`); the enabled byte and the 0x3C mask are kept as read, never edited.

### A5. Write settings

Every write except profile select (`writeAndConfirm`, hid.ts:495-501):
```
02 F5 00                       (open session)
02 F3 lo hi len 00 00 00 data  (one write)
02 F1 02 04
02 F1 02 01
02 F1 02 02
02 F1 02 08
02 F1 02 10
02 F5 01                       (close; sent in finally even if a send threw)
then F2 read-back of the same address/len; throw unless bytes match exactly
```
30 ms after every frame. No checksum. Writes are **persistent** (onboard flash/EEPROM; survives replug; the M724
doc and M612 hardware test confirm).

- **DPI stage value** (`setDpiStageValue`, hid.ts:189-200): encode first (validate), read active profile,
  read the 5-byte slot at `base(p)+2+6n`, write `[slot[0], v, r, v, r]` (enabled byte preserved). Returns snapped label.
- **Active stage**: write `[stage]` (1 byte) at `base(p)`.
- **Polling**: read 2 bytes at `0x32+2p`, write `[code, readByte1]`.
- **Lift-off (M724)**: read 2 bytes at `0x2A`, write `[level, readByte1]`.
- **Profile select** (`setProfile`, hid.ts:234-247) — replays RDCfg's MODE menu, **unbracketed**:
  ```
  02 F3 2C 00 02 00 00 00 [p-1] [readByte1]
  02 F1 02 01
  02 F1 02 04 / 01 / 02 / 08 / 10
  F2 read-back of 0x2C len 2
  ```
  `F1 02 01` alone stores the profile but keeps the old one running; the full block applies it immediately.

Ordering requirement: the single data write comes after `F5 00` and before the commit block; commit codes in the
order 04 01 02 08 10; `F5 01` last.

### A6. Per-model limits

| Model | DPI | Labels | Step | Stages | Polling | Lift-off |
|---|---|---|---|---|---|---|
| M724 | 200-12400 | 92 (0xCFF) | 100 | 5 | 125/250/500/1000 | Low/Medium/High at 0x2A |
| M901 | 200-12400 | 92 | 100 | 5 | same | none exposed |
| M908 | 200-12400 | 92 | 100 | 5 | same | none |
| M808 | 200-6200 | 61 | 100 | 5 | same | none |
| M612 | 500-8000 | 146 (table) | 10 | 5 | same | none |

5 onboard profiles on all.

### A7. Battery
None (wired only; `batteryPercent: null`).

### A8. Dangerous / avoid
- Leaving an `F5 00` session open (hangs the interface until replug) — always send `F5 01`.
- Malformed frames STALL. Writes to unmapped addresses are not guarded beyond 0..0xFFFF and len 1..8.
- Writing the profile byte with only `F1 02 01` leaves the device in an inconsistent "stored but not running" state.
- RDCfg's startup "full push" rewrites the entire memory (LED blocks, all five profiles, all buttons) — do not replay it.
- No firmware update, reset or pairing command exists in this client. (UtechSmart code mentions `02 F1 00 00` as a reset; see B8 — never send it here either.)

### A9. Not porting now (exist)
- Buttons: 4-byte slots (`81` left, `82` right, `83` middle, `84` back, `85` forward, `88` DPI cycle, `8a/89` DPI up/down,
  `8b/8c` wheel, `8d` profile cycle, `8f mods usage` combo, `90 00 usage` single key, `8e 01 usage` media, `99 81 03` rapid fire, `9b xx` LED cycle).
  Layouts: M612 `m612.ts:150`, M724 `m724.ts:118-124`, M908 `m908.ts:50-61`; M901/M808 unset. Codec `holtek.ts:241-279`.
- Lighting: M612 global selector 0x446 + per-effect blocks (`m612.ts:112-139`); M724 per-profile block 0x448+8p
  (`m724.ts:55-91`); M908/M808 per-profile with `[mode, kind]` table (`m908.ts:86-99`).
- Report 3 (64 B) `03 F3 20 00 0A ...` = scroll speed (RDCfg) and `03 F2 lo hi 20` 32-byte read (RDCfg `QueryDpi`, works on M724, unused).
- Macros: feature report 4 (RDCfg `FUN_0044db70`). Sniper / fire-key editor.
- Deprecated first-driver helpers (`src/redragon/deprecated.ts`) — superseded; `redragonEncodePollingRate` also overwrites profiles 2-3 to 1000 Hz, do not port.

### A10. Test vectors (Redragon)

1. Frames — `src/drivers/redragon/m612.test.ts:168-171`
   ```
   write(0x0044, [01 0e 00 0e 00])       → 02f3440005000000010e000e00000000
   write(0x0314, [01 6a 00 6a 00])       → 02f3140305000000016a006a00000000
   write(0x0032, [08 00 02 00 02 00])    → 02f33200060000000800020002000000
   read(0x0104, 5)                       → 02f20401050000000000000000000000
   errors: write len 0, read len 9, data byte 256
   ```
2. Read decode (BASE 0x32) — `m612.test.ts:178-184`
   ```
   answer 02 08 04 33 05 00 fa fa 01 0e 00 0e 00, decode(addr 0x0104, len 5) → [01 0e 00 0e 00]  (also without leading 02)
   same answer decoded for addr 0x0004 → error (byte3); len 6 → error; "...00 00 00..." instead of fa fa → error
   ```
   BASE 0x60 — `src/drivers/redragon/m901.test.ts:82-84`: `02 08 32 60 02 00 fa fa 02 00`, decode(0x0032, 2, base 0x60) → `[02 00]`; with base 0x32 → error.
3. M612 DPI — `m612.test.ts:137-140` (position → value/range/label):
   `0→0e/0/500, 1→0f/0/570, 6→14/0/760, 13→1b/0/1000, 39→35/0/2000, 65→4f/0/3000, 92→6a/0/4000, 93→36/1/4100, 94→37/1/4180, 120→51/1/6150, 144→69/1/7980, 145→6a/1/8000`.
   Snap: 550→570, 535→500 (tie→lower), 1234→1250 (`:152-154`). Fallback decode: (0x0a,0)→380, (0x80,0)→4830, (0x20,1)→2420 (`:162-164`).
4. M724 DPI — `src/drivers/redragon/m724.test.ts:98-101`:
   `1200→1b/0, 2400→36/0, 3500→4f/0, 5500→7c/0, 12400→8c/1, 800→12/0, 1600→24/0, 6200→8c/0, 6400→48/1`.
   Whole table as hex at `:115`. Snap: 1250→1200, 6300→6200, 6500→6400; decode(0x80,0)=5690 (`:125-130`).
   M901/M908: 500→0b/0, 800→12/0 (`m901.test.ts:126-127`).
5. Write sequences (strings = 15 data bytes after id, trailing zeros trimmed) —
   - DPI, profile 2 (p=1) stage 1 → 1234 DPI (snaps to 1250): `m612.test.ts:259-265`
     `f5`, `f30a010500000000210021`, `f10204`, `f10201`, `f10202`, `f10208`, `f10210`, `f501`
     (slot enabled byte 00 preserved; memory 0x10a..0x10e = `00 21 00 21 00`).
   - DPI, M724 profile 1 stage 0 → 1600: `m724.test.ts:186` `f5`, `f344000500000001240024`, commit block, `f501`.
   - Active stage 4 on profile 1: `m612.test.ts:282` `f5`, `f342000100000004`, commit block, `f501`.
   - Profile select 3: `m612.test.ts:380` `f32c000200000002`, `f10201`, `f10204`, `f10201`, `f10202`, `f10208`, `f10210` (no F5).
   - Lift-off High (M724): `m724.test.ts:250` `f5`, `f32a000200000002`, commit block, `f501`.
   - Polling (M724, p=1) → 125 Hz: memory 0x32..0x35 becomes `01 00 08 00` (`m724.test.ts:205-206`).

### A11. Captures vs code; disagreements; open questions

Agreement (checked byte by byte):
- `captures/redragon-m612/rdcfg-startup-push.hex` (114 RDCfg SET_FEATURE frames): write frame layout, slot addresses
  (0x44..0x5c, 0x104.., 0x1b4.., 0x264.., 0x314..), factory DPI codes `0e 1b 35 4f 6a`, polling blocks at 0x32 (len 6)
  and 0x38 (len 4), button bases/offsets, lighting addresses 0x446/0x448-0x468, commit frames and `F5 00/01` all
  match the encoders. Differences in RDCfg's behaviour (not the code): it writes the LED area and `F1 02 04`
  BEFORE opening `F5 00`; it sends `F1 02 02` + `F1 02 10` mid-session after the active-stage writes; it writes an
  extra block at 0x470 (`80 00 ...`) and 0x3C=`1f`, 0x3E=`00 00` that the code doesn't model; it sets the five
  active-stage bytes to 0,1,2,3,4 (so factory active stage == profile index — coincidence, hardware-confirmed as the active stage).
- `captures/redragon-m724/writes.hex`: every frame matches the encoders. But the hardware tests there sent only the
  area's own commit (e.g. `F1 02 02` for DPI, `F1 02 08` for polling) and **bracketed the profile select inside F5**,
  whereas the client sends the full 5-code block and leaves profile select unbracketed (RDCfg's way per static analysis
  + M612 capture). Both worked on hardware.
- `captures/redragon-m724/memory-dump.hex`, `redragon-m901/memory-dump.hex`, `redragon-m908/memory-dump.hex`: decoded
  values match the tests (M724 profile 1 stages 800/1200/2200/2400/2800 @1000 Hz; M901 profile 2 500/1000/2000/3000/6200
  @500 Hz, active stage 1; M908 profile 1 3100/3500/4500/5000/6200 @500 Hz, active stage 2). Dump headers confirm
  reads were done as `02 F2 lo hi 08` + GET → `02 08 lo BASE+hi 08 00 FA FA data`.
- `openmouse-hardware-test.json` (M612, M724): pass; collections `0x000C:0x0001, 0xFFA0:0x0001`.

Disagreements / caveats:
1. `docs/redragon-m901-testing.md` gives button addresses as `0x82 + 4s + 0xC0p`; that is wrong for p ≥ 2.
   The M901 dump shows profile 3's buttons at 0x1F2 (code's table), not 0x202. Likewise the M908 doc's "profile
   stride 0xC0" is only true for p0→p1. Use the base tables.
2. M901 doc says the dump covers `0x0000-0x07ff`; the file header and content cover `0x0000-0x04ff` (and its last
   three lines are duplicated).
3. Commit-code meanings: holtek.ts/M724 doc say 01 profile, 02 DPI, 04 lighting, 08 polling+lift-off, 10 after active
   stage; UtechSmart's legacy (Linux tool, "UNVERIFIED") names are 01 enter, 02 buttons, 04 dpi, 08 led, 10 exit.
   Sending the whole block sidesteps it.
4. Y bytes: client writes Y = X; Venus (B) and the M808 fake have Y = 0 on the device. Effect of Y on these sensors
   is not documented (X/Y split not supported/tested).
5. M901's product page advertises 16400/24000 DPI; not covered (capped at 12400). Venus (B) uses `range 4` = ×3 for
   >12400 — possibly the same mechanism, unverified on Redragon.
6. M901: buttons (20 slots) and lighting (`0x449+8p` 7-byte view) captured but effect names / physical order unverified → left unset.
   M808: button layout not captured. M808 Single Flash takes a colour, M908's doesn't.
7. Meaning of base(p)-2 (`05`), 0x3C mask, report-3 contents beyond scroll speed, block 0x470/0x478: unknown.
8. Redragon decoder requires the echo-low byte (`body[1] == addr & 0xff`); the Venus code calls that byte
   "unreliable" on FC55. Holds on all five Redragon units as far as the tests/dumps show.

---------------------------------------------------------------------------------------------------

## B. UtechSmart Venus MMO (wired) — 04D9:FC55

Files: `src/utechsmart/venus.ts` (codec + write planner), `src/drivers/utechsmart/hid.ts` (client).
Header (`venus.ts:1-12`): memory layout, F2 replies, bare F3 writes, keyboard combos and cited DPI pairs verified on
the owner's hardware; polling writes verified with F5/F1 02 08 matching official software; effective Hz NOT measured;
"Callers must read back after writing". No `verified` flag exists for this client; owner-tested on Windows/Edge.

### B1. Matching
`isSupported` (`hid.ts:90-93`, helper `:65-72`): `vendorId == 0x04D9 && productId == 0xFC55` AND one collection
(recursive) with `usagePage == 0xFFA0 && usage == 0x01` that declares BOTH feature report 2 AND feature report 3 in
the same collection. USB interface 2. WebHID filter `{0x04d9, 0xfc55, 0xffa0, 0x01}` (`vendors.ts:440-445`).
Single model; told apart from Redragon only by PID (Redragon's PID list does not contain FC55).

### B2. Transport
- Requests always SET_FEATURE report **2**, 16 B incl. id (15 data B sent).
- `F2` read request identical to Redragon except byte 4 = length up to **56**:
  `02 F2 lo hi len 00 ... 00` (`venus.ts:58-64`).
- Reply: GET_FEATURE report **2** if len ≤ 8 (16 B), report **3** if 9 ≤ len ≤ 56 (64 B incl. id) (`venus.ts:66-69`).
- Reply validation (`venus.ts:84-97`), body = answer minus report id (stripped if `answer[0]` == expected report id):
  ```ts
  body.length >= 7 + len && body[0] == 0x08 && body[3] == len && body[5] == 0xFA && body[6] == 0xFA
  && body[2] == ((0x60 + (address >> 8)) & 0xff)        // "status"; may be disabled for unknown firmware
  // body[1] (echoed address low byte) deliberately ignored: "unreliable" on FC55
  data = body.slice(7, 7 + len)
  ```
- Write `F3`: identical to Redragon (`02 F3 lo hi len 00 00 00 data`, len 1..8); address+len must not cross 0x10000.
- Delays (`hid.ts:38-44`): 5 ms after an F2, 8 ms after any other frame; 100 ms after `F5 00`, `F1 02 08`, `F5 01`
  in the polling sequence. No retries. Serialized queue. No checksum, no ACK.

### B3. First read-only request on connect
`readStatus` → `readMemory` (`hid.ts:200-210`) first reads 16 bytes at 0x002C:
```
SET_FEATURE(2) 02 F2 2C 00 10 00 00 00 00 00 00 00 00 00 00 00
(5 ms)
GET_FEATURE(3) → 03 08 xx 60 10 00 FA FA <16 bytes from 0x2C> ...  (64 B)
```
Real excerpt of those 16 bytes (fixture, `venus.test.ts:19`): `01 00 00 dc 05 c0 02 00 01 00 02 00 02 00 02 00`
(0x2C=active profile 1; 0x32..0x3B polling words). Then per profile: 64 bytes at base (56+8 split), and 82 bytes at
button base (56+26). A single 1-byte F2 read of 0x2C via report 2 also works (same family as Redragon with BASE 0x60).

### B4. Read settings — layout (`venus.ts:31-36, 132-155, 267-310`)
| Address | Content |
|---|---|
| `0x2C` | active profile 0-4 (reject otherwise) |
| `0x32 + 2p` | polling word `[code, unknown]`, code 1/2/4/8 → 1000/500/250/125 Hz; else pollingHz = null (client errors) |
| profile base `0x40,0x100,0x1B0,0x260,0x310` | header 4 bytes: `[0]` enabled stage count 1-10, `[2]` current stage 0..count-1 |
| base + 4 + 6n (n < count) | 6-byte stage record `[flag, code, range, ?, ?, ?]` (observed `?` = 00) |
| button base `0x80,0x140,0x1F0,0x2A0,0x350` | u16 LE slot count, must be 20 |
| button base + 2 + 4s, s 0..19 | 4-byte action; followed by 4 trailing records and `ff ff ff ff` sentinel (never touched) |

Stage count is read from the device (factory 5, capacity 10 inferred). DPI (`venus.ts:159-188`):
```
labels = 92 M724 labels (200..12400) + 12600..16200 step 300 (13) + 16400   → 106 labels
encode(dpi): integer 200..16400 required; nearest label, ties → lower
  label <= 12400 → M724 encode (range 0 / 1)
  label == 16400 → {value: 124, range: 4}            // special cap
  else           → {value: M724code(label/3), range: 4}   // range 4 = ×3
decode(value, range): if (value==124 && range==4) 16400
  scale = range==1 ? 2 : range==4 ? 3 : 1             // unknown range → ×1, no error
  i = BASE_CODES.indexOf(value)  (61 codes for 200..6200) → BASE_LABELS[i]*scale
  else round(value*scale*400/9/10)*10
exact = range in {0,1,4} && (value in BASE_CODES || (124,4))   // status marked unverified if any active stage not exact
```
Polling rates 125/250/500/1000. No LOD, lighting, battery.

### B5. Write settings (`venus.ts:328-374`, `hid.ts:236-268`)
Planner reads fresh memory, diffs old vs new record and writes ONE minimal contiguous F3 span; no-op → nothing sent.
- **DPI stage** (stage < count): record at base+4+6n; changes bytes [1],[2] only → e.g. `F3 lo hi 01/02 ... code [range]`.
  Sent **bare: no F5, no F1** (`COMMIT_AFTER_WRITE = []`). Persisted across replug (owner-tested).
- **Current stage**: 1 byte at base+2 (planner only; the HID client exposes no setter for it).
- **Button**: minimal span within base+2+4s. Bare F3. (not porting)
- **Polling** — always the full 2-byte word with byte 1 preserved, bracketed:
  ```
  02 F5 00                 (100 ms)
  02 F3 lo 00 02 00 00 00 code keep   (8 ms)   lo = 0x32+2p
  02 F1 02 08              (100 ms)   "settings apply"
  02 F5 01                 (100 ms)
  F2 read-back (5 ms)
  ```
  On any failure: one best-effort extra `F5 01`, original error rethrown. Replug persistence of polling untested.
- After every write: F2 read-back of each written span; mismatch → error.

### B6. Limits
DPI 200-16400 (106 labels, UI step 100); stages 1-10 per header (5 observed); 5 profiles (no profile-switch support);
20 button slots (slot 18 unused/hidden).

### B7. Battery
None.

### B8. Dangerous
- `02 F1 00 00` — referred to as "the F1 00 00 reset" (`hid.ts:40`); never sent, never buildable.
- `utechsmartVenusEncodeControl` (legacy, UNVERIFIED Linux-tool names enter/buttons/dpi/led/exit → `F1 02 01/02/04/08/10`) — not used by the client; avoid.
- Arbitrary F3 addresses can STALL (bounds check is numeric only).
- Never write the 4 trailing button records or the `ff ff ff ff` sentinel; never enable extra stages.

### B9. Not porting now
Buttons/combos (`venus.ts:190-256`), LEDs/macros (not implemented at all), profile switching (not implemented).

### B10. Test vectors (Venus)
1. `src/utechsmart/venus.test.ts:39-40`: `read(0x123, 8)` → `02 f2 23 01 08 00 00 00 00 00 00 00 00 00 00 00`;
   `write(0x123, [1,2,3])` → `02 f3 23 01 03 00 00 00 01 02 03 00 00 00 00 00`. Read len 56 → byte4 = 0x38; report ids: len 8→2, 9→3, 56→3.
2. `venus.test.ts:73`: apply = `02 f1 02 08` + 12×00. `:65`: session = `02 f5 0|1` + 13×00.
3. DPI pairs `venus.test.ts:119`: `(09,0)=400 (0b,0)=500 (12,0)=800 (16,0)=1000 (1b,0)=1200 (2d,0)=2000 (5a,0)=4000 (5c,1)=8200 (71,1)=10000 (6a,4)=14100 (7c,4)=16400`;
   snapping `:131` (e.g. 12750→12600, 12751→12900, 16301→16400); fallback `:135-138` `(5,4)=670 (5,1)=440 (5,0xfe)=220 (9,0xfe)=400`.
4. Planner `venus.test.ts:241-244` (stage record at 0x44 = `a5 16 00 c1 c2 c3`, 0x33=7e):
   dpi p0 s0 8200 → `F3` at 0x45 `[5c 01]`; dpi 2000 → 0x45 `[2d]`; currentStage 4 → 0x42 `[04]`; polling 1000 → 0x32 `[01 7e]`.
5. Client polling `src/drivers/utechsmart/hid.test.ts:195-197`: 125 Hz on p=1 with 0x35=7e →
   `f5 00`, `f3 34 00 02 00 00 00 08 7e`, `f1 02 08`, `f5 01`, then read `f2 34 00 02`.
6. Client DPI `hid.test.ts:176`: p=1 stage 0 → 8200: single frame `f3 05 01 02 00 00 00 5c 01` then read `f2 05 01 02`.

---------------------------------------------------------------------------------------------------

## C. Fater MCR-9000B — 04D9:A09F (UNVERIFIED on hardware)

Files: `src/fater/index.ts`, `src/drivers/fater/hid.ts`, `docs/fater-mcr-9000b.md`. Framing borrowed from
`pbludov/hv-ms735-config` (HAVIT MS735 04D9:A100) and the HP G360 tool (12C9:1027); "Everything below is unverified
on this mouse until a hardware test" (`index.ts:15`). No `verified` flag; client is read-only on purpose.

### C1. Matching
`isSupported` (`src/drivers/fater/hid.ts:31-37`): `vendorId == 0x04D9 && productId == 0xA09F` AND some collection (recursive)
with `usagePage == 0xFF00` (usage NOT checked, no report-id check). Owner report: IF2, usage page 0xFF00 usage 0xFF00,
9-byte feature report (unnumbered, 8 data B) + 33-byte output report (32 data B), no input report.
bcdDevice 0x0302, manufacturer "E-Signal", product "USB Gaming Mouse".

### C2. Transport
- Feature report, **report id 0 (unnumbered)**, **8 data bytes** (hidapi buffer: `[0x00, b0..b7]`).
- Frame: `b0` command (bit 7 = GET), `b1..b6` args, `b7` checksum.
- Read = SET_FEATURE(GET frame) then GET_FEATURE(0); reply echoes the GET command byte in b0, value at b2 (b1 = 0 pad).
- Checksum (`index.ts:54-58`): `b7 = (0xFF - (b0 + b1 + ... + b6)) & 0xFF`.
  Worked example (test): `03 00 02 00 00 00 00 ??` → 0xFF − (0x03+0x02) = 0xFA.
- Reply decode (`index.ts:79-83, 97-100`): strip a leading 0x00 if reply length > 8; require `body[0] == command|0x80`;
  value = `body[2]`. Reply checksum NOT verified. Any exception/STALL → value null. No delays, no retries.

### C3. First request on connect
```
SET_FEATURE(0) 83 00 00 00 00 00 00 7C     (GET polling divider)
GET_FEATURE(0) → 83 00 dd .. .. .. .. cs   dd = divider; Hz = round(1000/dd), dd=0 → null
SET_FEATURE(0) 84 00 00 00 00 00 00 7B     (GET active profile)
GET_FEATURE(0) → 84 00 pp ...              pp = profile 1..8
```
`0x82 00 00 00 00 00 00 7D` (blink/ping, replies with its own command byte) exists but is not sent by the client.

### C4-C5. Settings
Readable: polling divider (cmd 0x03/0x83, 1000/n Hz, n ∈ {1,2,4,8}) and active profile (cmd 0x04/0x84, 1-based, 8 profiles).
Writes (not implemented; hypothesis): same frame without bit 7, value at b2, e.g. 500 Hz → `03 00 02 00 00 00 00 FA`.
DPI/buttons/lighting live in 128-byte config pages `0x8C/0x0C` (control) and `0x8D/0x0D` (buttons) read via raw
interrupt-IN and written as 32-byte output reports (MS735: DPI table at page offsets 84 and 92, dpi = (byte+1)*100,
max 12000 — MCR-9000B advertises 12400, so layout likely differs). Not implemented.

### C6. Limits
Polling 125/250/500/1000; 8 profiles; DPI unknown (manual: 1000-12400, six steps).

### C7. Battery — none. ### C8. Dangerous — page writes (`0x0C/0x0D` 32-byte output reports) unknown; don't send.
### C9. Not porting — config pages, lighting, macros.

### C10. Test vectors (`src/drivers/fater/hid.test.ts`)
- `:24-26`: GET blink → `82 00 00 00 00 00 00 7d`; GET divider → `83 00 00 00 00 00 00 7c`; SET divider 2 → `03 00 02 00 00 00 00 fa`.
- `:30-33`: reply `83 00 04 00 00 00 00 78` (or `00 83 00 04 ...`) → divider 4; same reply checked against 0x84 → null; 3-byte reply → null.
- `:86`: readStatus sends exactly `83 00 00 00 00 00 00 7c`, `84 00 00 00 00 00 00 7b`; dividers 1/2/4/8 → 1000/500/250/125.

### C11. Open questions
Whole protocol unproven on this mouse (no capture; owner test pending). Reply checksum and byte 1 semantics unknown.

---------------------------------------------------------------------------------------------------

## Identify step summary (family probe, read-only)

| Candidate | Probe | Expected reply |
|---|---|---|
| Redragon Holtek (FC4D/FC5E/FC5F/FC61/FC7A) | feature rpt 2: `02 F2 2C 00 01` + zeros (16 B) then GET rpt 2 | `[02] 08 2C {32|60} 01 00 FA FA pp`, pp < 5 |
| UtechSmart Venus (FC55) | same frame (len 1 → GET rpt 2) or client's `02 F2 2C 00 10` → GET rpt 3 | `[02|03] 08 ?? 60 len 00 FA FA data` (don't check echo-low) |
| Fater (A09F, page 0xFF00) | feature rpt 0: `83 00 00 00 00 00 00 7C` then GET rpt 0 | `[00] 83 00 dd ...`, dd ∈ {1,2,4,8} |

Byte 3 of the Holtek reply splits M612/M724 (0x32) from M808/M901/M908/Venus (0x60); PID decides the model.

