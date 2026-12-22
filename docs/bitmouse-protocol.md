# ATK "BITMOUSE" protocol (driver/bitmouse.rs)

ATK V HUB (hub.atk.pro) speaks two mouse protocols. The older one (Compx, usage page FF04) is in
`driver/compx_brands.rs`. Most newer Dragonfly A9 mice use the second one, which the hub calls **BITMOUSE**
(`solutionProvider: BITMOUSE`, controller class `Q` in the chunk below). This file is what `driver/bitmouse.rs` is
built from.

## Source and evidence

Everything here comes from the official ATK V HUB web bundle, **build 3.2.37**
(`bpcdn.atkgear.com/hub-v3/production/3.2.37/static/`), downloaded on 2026-12-20, read as text (pretty-printed with
js-beautify), never run. Nothing was sent to a mouse; no BITMOUSE mouse was plugged in while this was written.

| file | sha256 |
|---|---|
| `filter-Bb91Xg54.js` (BITMOUSE transport, commands, device table) | `b7db3c68f1d79863e0fa4bea4edd86a144ab433456ab6ce8d3c8f07c8b8738af` |
| `useDevice-Bb8fueP-.js` (UI: rate lists, LOD / debounce / sleep lists, DPI stage editing) | `d2728784c232ade2e5ae864b74098adc2cb949c99df63b5f2c7be1acf46f34c1` |
| `mouse-skins-LYdLUUBb.js` (DPI range per sensor) | `ba35dccac4ebf28582949541f6192fc52bdac62de9cd0e7f1c79d849ca75e049` |

REA (`analyze_javascript_application`, structure-only, static) over the BITMOUSE chunk:
artifact Evidence **`ev_52400864dfe4c1083fc6e4aa7573ab1e37e66ef62d3cdf61d86a3acbe2a8520f`** (summary view
`ev_dae2240ea865938c4b5885c21f9e91793bb94a3618a77c02443b0e408fe52cf1`). REA records the artifact and its
coverage; the per-command proof below is cited as **B-nn** = line in the pretty-printed `filter-Bb91Xg54.js`
(js-beautify 1.15.1, `-s 2`) and **U-nnnnnn** = line in the pretty-printed `useDevice-Bb8fueP-.js`.

## Transport (B-147..222, B-2008..2058, B-3072..3084)

- HID collection: VID 0x373B, **usage page 0xFF05, usage 1** (every filter in the BITMOUSE list).
- Output report **ID 8**, 63 data bytes (`sendReport(8, frame)`), no feature reports.
- Frame: `[0] ck, [1] 0x72, [2] paramLen, [3] sn (0), [4] target, [5] cmd, [6] cmdLen, [7..] data`.
  `ck = sum(bytes 1..62) & 0xFF`, computed after `target` is set (B-206, B-3077).
- `target`: 0 on a cable and for receiver commands (`dongleInstructions`), 1 for mouse commands through a receiver
  (B-81, B-3077).
- Reply (input report): after the report ID the bytes line up with the frame: `[1] 0x72, [2] status (0 ok, 2 =
  ignore and keep waiting, 0xFF = error), [5] cmd, [6] len, [7..] data`. The hub matches replies on the cmd only
  (B-2033..2045). Timeout 10 s, 3 retries (B-2061).
- Unsolicited reports: byte 2 = 0x73, byte 3 = type: 1 DPI changed, 2 profile changed, 4 sleep, 5 wake (B-2018..2031).
  A report with cmd 2 nobody waits for = the mouse's DPI button (B-2046..2050).

## Commands used by Wispmouse

| cmd | name | paramLen / cmdLen | data | evidence |
|---|---|---|---|---|
| 9 | GetCurrentMouseConfig | 20 / 18 | reply: see below | B-1230..1286, B-3221 |
| 23 | GetAddressData | 10 / 13 | addr u16 LE, len; reply data at 7+3 | B-1371..1389 |
| 7 | GetBatteryLevel | 2 / 1 | reply [7] = percent | B-1063..1071, B-2348 |
| 15 | GetBatteryChargingStatus | 2 / 1 | reply [7] = 1 charging | B-1072..1080 |
| 28 | GetDeviceVersion | 5 / 3 | reply [7..10] = a.b.c | B-1399..1407 |
| 26 | GetDeviceType | 2 / 1 (to receiver) | reply [7] = enum te | B-1390..1398, B-99 |
| 74 | MouseCidMid read | 8 / 6 | [0] (operate 0); reply cid [8], mid u32 [9..13] | B-1491..1519, B-2395 |
| 177 | GetMouseFeatureSupport | 3 / 1 | reply [7] bits: 1 dpiToggle, 2 scrollReverse, 4 centre V2, 8 13K, 16 turn, 32 glass, 64 LOD26, 128 frame sync | B-1886..1917 |
| 39 | MouseScrollReverse | 4 / 2 | read [0]; write [1, on]; reply [8] | B-1930..1945, B-2748, B-2828 |
| 1 | SetReportRate | 3 / 1 | code: 1000=0, 500=1, 250=2, 125=3, 8000=4, 4000=5, 2000=6 | B-86, B-1122..1130, B-2685 |
| 2 | SetDpi | 12 / 10 | stage, x u16, y u16, b, g, r, 0, current | B-1131..1155, B-3240..3265 |
| 3 | SetSilentHeight (LOD) | 4 / 2 | [0, code − 1] | B-1156..1167, B-2776 |
| 22 | SetStabilizationTime (debounce) | 3 / 1 | ms | B-1362..1370, B-2792 |
| 13 | SetMotionSync | 3 / 1 | 0/1 | B-1314..1322 |
| 11 | SetLinearCorrection (angle snap) | 3 / 1 | 0/1 | B-1296..1304 |
| 12 | SetRippleControl | 3 / 1 | 0/1 | B-1305..1313 |
| 21 | SetSensorSleepTime | 5 / 2 | seconds u16 LE | B-1353..1361 |
| 33 | SetSensorAngle | 4 / 2 | [enabled, degrees as i8] | B-1431..1448, U-127401..127404 |
| 20 | SetLEDLightEffect | 6 / 3 | [mode, brightness, speed] | B-1323..1352 |
| 5 | SetButtonKey | 8 / 5 | [button, class, 3 bytes] | B-1168..1198, B-2520 |

### GetCurrentMouseConfig reply (data offsets from byte 7) — B-1230..1286, B-2694

`0` profile, `1` version, `2` polling code, `3..4` dpi, `5` LOD − 1 ("offsetCalibration"; the hub shows
`silentHeight = offsetCalibration + 1`), `6` motion sync, `7` angle snap, `8` ripple, `9..10` sleep seconds,
`11` debounce ms, `12..16` button classes (left .. forward), `17` DPI-toggle.

### Address map (GetAddressData)

- **DPI** 1..70, read as 7 × 10 bytes (B-3228..3239): `[0]` current stage (0-based), `[1]` count byte, then 8 ×
  `[x lo, x hi, y lo, y hi, b, g, r, 0]` (B-838..883). The hub's DPI list for BITMOUSE is the stages with x and y
  above 0 (U-124855); a stage is deleted by writing it as 0 and the list is compacted (U-125131..125190). Adding a
  stage writes it with "current" off (U-125099..125113). Picking a stage = SetDpi with current = 1 (U-124992..125015).
- **Light** 76..78 `[mode, brightness, speed]` (B-2585): mode 0 off / 1 breathing / 2 steady, brightness
  85/170/255, speed 10/15/20 (B-884..932).
- **Buttons** 82..111, 3 × 10 bytes (B-2490..2519): 6 records of `[class, modifiers, mouse, key lo, key hi]`
  for left, right, middle, back (side1), forward (side2), bottom (B-515..543, B-2261..2275).
- **Sensor angle** 2692..2693 `[enabled, degrees]` (B-3153..3161); the UI shows a byte above 30 as negative and
  offers −30..30 (U-127401..127404, U-127435).

### Button classes (B-89..91, B-544..836)

0 none (= the slot's default), 1 mouse (value 0 left, 1 right, 2 middle, 3 back, 4 forward, 5 bottom), 2 system key,
3 keyboard, 4 macro, 5 fire key, 6 turn-around, 10 DPI cycle, 11 DPI +, 12 DPI −, 13..16 scroll up / down / left /
right, 17..21 profile 1..4 / loop, 255 off. SetButtonKey sends 4 bytes after the button index: mouse
`[1, 0, value, 0]`; keyboard `[3, modifiers, key lo, key hi]`; system key `[2, 0, key lo, key hi]`; fire key
`[5, clicks, interval u16]`; every other class `[class, 0, 0, 0]`.

**Write and read layouts differ** for keyboard / system / fire-key records (the read record has a "mouse" byte at
2 that the write does not send). For mouse buttons and the class-only actions they agree. Wispmouse writes only
mouse buttons, DPI cycle / + / −, the four scroll directions and "off", and checks each by reading the record back.

## Sources (OpenMouse)

Ported from **OpenMouse mouse-protocol** (AGPL-3.0, https://github.com/OpenMouse-Project/mouse-protocol):

- @7f0c253 `src/bitmouse/index.ts`, `src/drivers/atk/bitmouse-hid.ts`: DPI grids of PAW3955 MASTER and CORE26K;
  `captures/vxe-r1-nk/` (VXE R1 NK, mouse fw 1.0.12, receiver fw 1.0.20): the request frames for identify, device
  type, version, battery, charging, config and address reads on cable and receiver, the address echo and the reply
  shapes. These are the only BITMOUSE hardware traces; all are reads.
- @f9aa90b `BITMOUSE_PRODUCTS`: the list of VXE and unnamed ids; A9 Plus 3.0 NK (2,34) behind the NANO receiver 1216.
- `captures/atk-a9-plus-nk/` are **not** BITMOUSE (Compx 17-byte frames, 373B:1115 / 10C9) and prove nothing here.

No write is hardware-proven by any source. OpenMouse's GetCurrentMouseConfig lengths 19/17 and the hub's 20/18
both answer alike in the traces; Wispmouse keeps the hub's 20/18.

## Per-model values

- **DPI range by sensor** (mouse-skins `L`): PAW3311 200..15000 step 100; PAW3315 200..16000 step 100; PAW3395SE
  200..18000 step 50; CORE26K 50..26000 step 50; PAW3395 Ultra 100..30000 step 50; PAW3950DM 50..36000 step 50;
  PAW3950 Ultra 10..42000 (step 10 below 10000, 50 below 30000, 100 above); PAW3955 MASTER 1..50000 (step 1 below
  40000, 2 above). Where OpenMouse's grid differs, Wispmouse offers the common one: CORE26K step 50 below 10000, 100
  above; PAW3955 MASTER 10..50000 step 10 below 10000, 50 below 40000, 100 above. For BITMOUSE the hub writes the DPI value as is (U-125063..125075).
- **LOD** (U-130092..130190, U-130207..130266, U-120866): PAW3395SE / CORE26K / PAW3395 Ultra: 1 mm (1), 2 mm (2);
  PAW3950DM adds 0.7 mm (3); PAW3950 Ultra / PAW3955 MASTER: 0.7..1.7 mm as codes 1..11; PAW3311 / PAW3315: none.
- **Debounce** 0, 1, 2, 4, 8, 15, 20 ms; mice with `noZeroKeyDebounce` without 0 (U-128520..128560,
  U-128628..128632). `deviceFeatures.KeyDebounceDelay: false` (Flux 9 / 9 EX) = no debounce control (U-120925).
- **Sleep** 30 s, 1, 2, 3, 5, 20, 25, 30 min, sent as seconds (U-128561..128585, U-130035..130047).
- **Polling** 125/250/500/1000, plus by GetDeviceType (U-125678..125685, U-125401..125437): dongle2K → 2000;
  dongle4K → 2000/4000; dongle8K, wired8K (and NearLink) → 2000/4000/8000; dongle1K, wired1K, wired2K, wired4K → no
  more. **Wispmouse never offers or sends 8000** (code 4 is refused by the whitelist); an 8000 Hz setting made by
  the hub is shown as "unknown, kept".
- **DPI light and stage colours**: only where `deviceFeatures.DpiRgb` is not false (U-120971..120974).
- **Sensor angle**: unless `deviceFeatures.SensorAngle` is false (U-120985..121007).
- **Bottom button**: unless `deviceFeatures.BottomButton` is false.
- **Scroll reverse**: only with feature bit 2 of GetMouseFeatureSupport (B-2748, B-2829).

## Identification

The hub reads MouseCidMid (74, operate 0) and looks up `"cid,mid"` in its BITMOUSE table (B-2395..2425). These
numbers **overlap the Compx table** (BITMOUSE 2,4 = A9 Plus NK; Compx 2,4 = Dragonfly F1 PRO MAX), so the
**usage page** decides the family: the driver opens FF05 collections only and never sends anything to an FF04
collection. A mouse behind a receiver is asked with target 1.

### ATK mice in the driver (VID 0x373B, CID,MID)

VXE and unnamed mice (hub 3.2.37 table, ids also in OpenMouse f9aa90b) are listed after this table.

| sensor | mice (cable PID, CID,MID) |
|---|---|
| PAW3311 | A9 SE NK 1222 (2,2) |
| PAW3315 | A9 SE 3.0 NK 130F (2,32), 134D (2,39) |
| PAW3395SE | A9 2.0 NK 1223 (2,3); X1 SE Nearlink 1299 (2,16) |
| CORE26K | A9 3.0 NK 1305 (2,29), 134E (2,38); X1 SE NK 130E (2,33); X1 V3 SE NK 1376 (2,50) |
| PAW3395 Ultra | **A9 Plus NK 1224 (2,4)**; A9 Pro Max 2.0 NK 11DB (2,1) |
| PAW3950DM | **A9 Plus NK 1300 (2,26)**; A9 Pro Max 2.0 NK 1301 (2,27) |
| PAW3950 Ultra | ZERO 1154 (1,1); A9 Ultimate 3.0 1211 (1,2); A9 Mini 1268 (1,16); Ghost Ultimate 123A (1,3); **A9 Plus NK 1263 (2,13)**; A9 Pro Max 2.0 NK 1264 (2,14); A9 NB ULTRA 12D0 (2,20); A9 ULTRA MAX 2.0 128F (1,7); U2 Plus NK 12E3 (2,25); F1 V3 ULTRA MAX 1307 (1,19); A9 Ultimate 1314 (1,22); **A9 Plus 3.0 NK 1337 (2,34), 134F (2,40)**; A9 Pro Max 3.0 NK 1338 (2,35), 1350 (2,41); A9 Air 1343 (1,26); F1 V3 ULTIMATE 1344 (1,27) |
| PAW3955 MASTER | ZERO + 129E (1,8 and 8,1); A9 Ultimate + 1287 (1,9), 12F1 (1,15); A9 Air + 1288 (1,6); PHANTOM ULTIMATE 12CE (1,10), 1312 (1,21), 137E (1,36); X1 ULTIMATE 2.0+ 12D9 (1,12); X1 Ultra Max 2.0 + Tri-Mode 12DE (1,13); X1 Air+ 12EC (1,14); F1 V3 ULTIMATE+ 1304 (1,17), 1308 (1,18), 1345 (1,28); A9 Mini + 1251 (1,4); ZERO + GENGAR EDITION 1331 (1,24); Flux 9 1372 (1,35); Flux 9 EX 1387 (1,42) |

### VXE and unnamed mice

| sensor | mice (cable PID, CID,MID) |
|---|---|
| PAW3311 | VXE V3 NK 1213 (2,5); VXE R1 S NK 124D (2,9) |
| PAW3315 | VXE R2 SE NK 12B1 (2,19); VXE V3 NK 12D2 (2,21), 135D (2,45); VXE R1 S NK 1310 (2,31), 135B (2,44); VXE V3 Silent NK 1366 (2,48) |
| PAW3395SE | VXE V3 PRO NK 1214 (2,6); VXE R1 NK 124C (2,8) |
| CORE26K | VXE V3 PRO Max 127B (2,15); VXE R1 SE+ 12DC (2,22), 1368 (2,42); VXE V3 PRO NK 1306 (2,30); VXE R1 NK 1311 (2,28), 135C (2,43); VXE V3 Pro NK 135E (2,46); VXE V3 Pro Silent NK 1367 (2,49); unnamed 1369 (2,47) |
| PAW3395 Ultra | VXE V3 Plus 1215 (2,7) |
| PAW3950 Ultra | VXE R1 PRO MAX 2.0 NK 129A (2,17); unnamed 12A3 (2,18), 12E1 (2,23), 1325 (1,29), 1326 (1,25), 133D (2,36), 134C (2,37) |
| PAW3955 MASTER | unnamed 12D8 (1,11), 130B (1,20), 1324 (1,23), 133C (5,3), 1357 (1,30), 135A (1,31), 1371 (1,33), 1374 (1,34), 1385 (1,38) |

Unnamed = "Mouse" in the hub; shown as "ATK (tanpa nama, PID)". A mouse without sensor angle in a group that has
it (VXE V3 Plus, VXE R1 PRO MAX 2.0) gets caps without it.

## Unknown models (family)

`family` = (373B, FF05): a PID no driver lists is opened and asked only MouseCidMid; with a CID of 1, 2, 5 or 8 in no
list it gets basic caps (DPI 200..15000 step 100, polling up to 1000, debounce without 0 ms), read back and rolled
back on a mismatch. A new receiver id is opened only if it reports a wired device type.

### Receivers (all BITMOUSE mice; `receiver: true` in the hub)

1155, 11DC (NK 8K NANO), 1216 (NK NANO), 124F, 1290, 1291, 12D1 (8K TOWER, NearLink), 12CD, 1315, 12AF, 12F5, 12EA,
1332, 1302, 1375, 133E, 133F (NK NANO), 1346, 1347, 1348, 134B. Most are named "8k"; Wispmouse keeps them at
4000 Hz or below.

### Shared ids

- None of these PIDs is claimed by another Wispmouse driver (checked against every `(0x373B, ..)` in `driver/`).
- In the hub, **0x12AF** (8k NANO dongle-L) is also listed on usage page FF04 (Compx) and **0x11DB** also on
  FFB1/FFB3: the driver only opens the FF05 collection of those.

## Never sent (whitelist `allowed()`)

Reset (19), SetSensorModel (31), SetPerformanceMode (37), MouseCidMid write (74 operate 1, "model correction"),
everything from 128 up except GetMouseFeatureSupport (177): dongle connect status / pairing / clear pairing / dongle
light / dongle version / CID-MID via dongle (129..137, which share numbers with the firmware commands
GET_IMAGE_LIST..RESET 128..133), recovery (144/145), and also: SetMacroKey (6), SetCurrentMouseConfig (profile, 10),
SetFarDistance (27, long range), BHOP (34), virtual centre (170/183), dynamic sensitivity (171/172), DPI toggle (175),
turn-around (186), frame sync (190), hall switch (185), GetChipId (71), address writes (24), SetSilentHeight with a
height other than 0, polling code 4 (8000 Hz).

## Left out, and why

- **Macros**: one macro per button, streamed as events with SetMacroKey; the hub never reads them back
  (`getMacro` returns nothing), so a write could not be checked. Wispmouse's slot model does not match either.
- **Onboard profiles**: SetCurrentMouseConfig takes an index, but the number of profiles is not in the bundle.
- **Keyboard / media / fire-key / profile / turn-around button actions**: the write and read layouts differ (above);
  only a real mouse can show what the firmware stores.
- **Performance mode** ("competitive firmware", 20K fps / 13K, corded 8K): SetSensorModel is forbidden, and
  SetPerformanceMode is tied to the 8K / corded modes.
- **8000 Hz**, long-range ("far distance"), sensor centre point, dynamic sensitivity, BHOP, frame sync,
  turn-around, hall switches, the receiver's own light: not offered.
- **Save to flash**: the protocol has no save command (every setter takes effect on its own), so
  `save_permanent` stays false.
- **Sensor mode** (command 31 in OpenMouse): no hardware write proof, and it stays on the never-sent list.

## Status

`verified: false` for every model: built from the hub only. First test on a real mouse (read-only first): CID/MID,
GetCurrentMouseConfig, the DPI area and the button records; then one write each, with the old value recorded,
read back and restored.
