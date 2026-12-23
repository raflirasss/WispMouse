# Fantech mice: protocol notes

Driver: `app/src-tauri/src/driver/fantech.rs`. Source: the official downloads on
fantechworld.com/pages/download-mice (Shopify CDN links on that page), analysed statically with REA and
dumpbin. Nothing was installed, run or connected. No mouse was tested (`verified: false`).

## Families on the download page

| Family | Software | Mice | Status in Wispmouse |
|---|---|---|---|
| Compx (BK chip), VID 3554 | .NET "Mouse Drive Beta" 1.0.0.4 + native HIDUsb.dll ("HIDUsbTest - V11") | Aria II, Aria II Pro, Aria E, Helios II, Helios II Pro, Helios II Pro S, Teevolution Helios II Pro, Blake Wireless (WGC5), Crypto Wireless (WGC3), Blake S (WGC5S), Kanata S (WG9S) | **configurable**: `fantech-3395`, `fantech-3311`, `fantech-3325` |
| JM03 "OemDrv" (Compx protocol over feature report 8), VID 25A7:FA7B/FA7C | OemDrv.exe (other build than Inno X1's) | Aria XD7 (Atomic/Huano/Kailh), Helios Go XD5, Helios XD3V2 | PIDs owned by `inno.rs`; see "JM03" below |
| JM01, 25A7:FA56/FA55 | OemDrv (older) | Helios XD3 | not analysed |
| Sinowealth / Holtek / others (18F8:1086/0FC0, 30FA:1701, 258A:xxxx, 04D9:xxxx, 36A4:40xx) | various | Blast X7, Phantom X15, Crypto VX7, Hive, Rangers, Cyber, Combat, Crypto II WG7V2, … | not claimed: generic chip IDs shared by other brands |

Web drivers linked from the page (device.yxt-tech.com, test.yxt-tech.com, qmk.top) belong to OEMs, not to
Fantech, so they were not fetched.

## Compx family (fantech.rs)

### Device

- Config.ini (base64 with a `Company`/`DriveName` prefix): `Vid=3554`, `Interfaceid=1`, `Deviceid=5`.
- HIDUsb.dll builds its needle as `vid_%ls&pid_%ls&mi_%02d&col%02d`, so the app opens the path containing
  `mi_01&col05`. The usage page of that collection is not in the code. Wispmouse lists the vendor pages
  FF00..FF0F, keeps only paths with `mi_01` and `&col05` whose reports are 17 bytes, and sends nothing until a
  path qualifies.
- Report ID 8, 17 bytes, WriteFile / ReadFile: `08 cmd 00 addrHi addrLo len data[10] ck`, where
  ck = 0x55 − sum(bytes 0..15). The transfer (0x1000A0C0) waits 100 ms and tries 3 times. It accepts a reply
  when its checksum (0x1000C190) is right and reply[1] == request[1].
- Bit 7 of the length (`|0x80`) is set only when the flag at 1001E881 is on. Only the keyboard start
  variants set it; `UsbServer_Start` clears it, so the mouse uses the plain length.

### Commands used

| Cmd | Frame | Reply | Source |
|---|---|---|---|
| 0x03 online | `08 03 00…` | [6] != 0 | 0x1000CD40, CS_isDeviceOnLine |
| 0x04 battery | `08 04 00…` | [6] level, [7] charging, [8..9] mV BE | 0x1000CDC0 |
| 0x01 ReadCidMid | `08 01 00 00 00 08 r r r r` (r = rand()%100+1) | CID = [10], MID = [11] | CS_UsbServer_ReadCidMid 0x1000CBF0 → 0x1000C270; CS_GetDeviceInfo 0x10006420 |
| 0x08 read | `08 08 00 aH aL len` (≤10) over 0..0xC0 | data at [6..] | ReadAllFlashData 0x1000CA70/0x1000CBD0 |
| 0x07 write | `08 07 00 aH aL len data` | echo | 0x10006B00 (one field), 0x10006BE0 (≤10-byte chunks) |

UsbCommandID enum (.NET constants): 01 EncryptionData, 02 PCDriverStatus, 03 DeviceOnLine, 04 BatteryLevel,
05 DongleEnterPair, 06 GetPairState, 07 WriteFlashData, 08 ReadFlashData, 09 ClearSetting, 0A StatusChanged,
0B SetDeviceVidPid, 0C SetDeviceDescriptorString, 0D EnterUsbUpdateMode, 0E GetCurrentConfig,
0F SetCurrentConfig, 10 ReadCIDMID, 11 EnterMTKMode, 12 ReadVersionID, 14/15 4K dongle RGB,
16/17 long range, F0/F1 keyboard CID/MID. Wispmouse sends only 01, 03, 04, 07 and 08.

### Flash image (CS_ProtocolDataParser 0x100068D0)

Every value is stored as `[v, 0x55−v]`:

| Addr | Field |
|---|---|
| 0x00 | report rate: 1 = 1000, 2 = 500, 4 = 250, 8 = 125, 16 = 2000, 32 = 4000 |
| 0x02 | DPI stage count |
| 0x04 | current stage (0-based) |
| 0x06 / 0x08 | x / y spindown |
| 0x0A | LOD |

DPI records are 8 × 4 bytes at 0x0C + 4n, laid out `[x, y, flags, 0x55−x−y−flags]`.

Further fields:

| Addr | Field |
|---|---|
| 0x2C+ | colours |
| 0x4C+ | DPI LEDs |
| 0xA9 | key debounce |
| 0xAB | motion sync |
| 0xAD | LED off time |
| 0xAF | angle snap |
| 0xB1 | ripple |
| 0xB3 | move-off LED |
| 0xB5 / 0xB7 / 0xB9 | sensor sleep enable / time / power saving |

CS_ProtocolDataUpdate (0x10006D40) writes each changed field as its own frame. Pairs go with len 2 at
0, 2, 4, 6, 8, 0x0A and 0xA9..0xB9. DPI records go with len 4 at 0x0C + 4n. LED blocks are written too.
**On the Fantech mice Wispmouse writes only polling (0x00), stage (0x04) and DPI records**, each exactly as one of
these frames. The two Noir M1 mice have more, see "Noir M1 Nex / M1 Lite: full settings" at the end.
Polling is limited to 125..1000 Hz. Debounce and the extras are not written: the app's per-model option
lists were not traced.

### DPI encoding (.NET, IL 0x3f042–0x3f235; SensorDPIFile.GetSensorDPI)

- **PAW3395** (not in `driver_sensor.h`, so linear):
  - code = dpi/50 − 1 with flags 0.
  - When DPIex = 0x11 and dpi > Max[0] (26000): code = dpi/100 − 1 with flags 0x11.
  - hi = code >> 8; flags |= hi<<2 | hi<<6; x = y = code & 0xFF.
  - Up to 26000 this is identical to `compx_brands::Sensor::P3395`, which a test checks. Above it, Fantech
    uses /100 + 0x11 from 26100, where ATK uses /50 up to 30000.
- **PAW3311 / PAW3325** (listed in `driver_sensor.h` as `#define SENSOR_<type>_DPI_<dpi> 0x<code>`):
  GetSensorDPI walks the lines in order from Min[0] in Step[0] steps, so DPIList[k] = Min + k·Step and
  DPIValueList[k] = code. The record is x = y = code, flags 0. Wispmouse supports only this first range:
  PAW3311 50..10000 by 50, PAW3325 200..5000 by 100. The second DPIRange (PAW3311 10100..12000 with 0x22,
  PAW3325 5200..10000 with 0x11) is not in the table; before the model is known such a record shows as unknown
  and is never rewritten. Once CID/MID names the model, its group writes that range too (see "Fantech models"). The tables are the same in all 11 Compx installers (md5 checked); they are copied
  into `T3311` and `T3325`.
- **Decoding:** Wispmouse accepts a stored record only when its encoder gives back the same 4 bytes.
  Any other record is shown as 0 (`KEEP`) and kept.

### Models (Config.ini)

| Model | CID/MID | Sensor | Cable PID | Dongle PID | DPI |
|---|---|---|---|---|---|
| Helios II Pro | 13/1 | 3395 | F521 | F520, F523 | 50..32000 |
| Teevolution Helios II Pro | 14/1 | 3395 | F521 | F520, F523 | 50..32000 |
| Helios II | 13/4 | 3395 | F536 | F535, F537 | 50..32000 |
| Helios II Pro S | 13/5 | 3395 | F5A5 | F523 | 50..32000 |
| Aria II Pro | 13/8 | 3395 | F5A5 | F523 | 50..26000 |
| Aria II | 13/9 | 3395 | F511 | F512 | 50..26000 |
| Blake S (WGC5S) | 13/6 | 3311 | F500 | F501 | 50..10000 |
| Kanata S (WG9S) | 13/7 | 3311 | F500 | F501 | 50..10000 |
| Aria E | 13/10 | 3311 | F511 | F5D5 (**not claimed**) | 50..10000 |
| Blake Wireless (WGC5) | 13/2 | 3325 | F500 | F501 | 200..5000 |
| Crypto Wireless (WGC3) | 13/3 | 3325 | F500 | F501 | 200..5000 |

The CID is parsed as decimal (IL 0x30777: base64-decode, strip DriveName, one-argument int parse;
StringToInt reads hex only with a `0x` prefix), so CID 13 = 0x0D. This is inferred from the IL, not seen
on a device; if it is wrong, no model matches and nothing is written.

### Driver behaviour (fantech.rs)

- Any StatusChanged (0x0A) frame marks State stale and re-reads the image. The pending flag is cleared before
  the read. A re-read that gets no answer is retried every 10 s with one short try, not on every worker tick.
  Until a re-read succeeds, `apply_settings` refuses to write and reads the mouse into State first.
- If a write gets no answer partway through an apply, the earlier fields may already be written. The driver
  then marks a re-read as pending, so the next apply cannot write a request built from the old State.
- Cable flag (charging): a cable PID counts only if its path did not answer as another mouse. F500/F511 are
  shared by several models, so an Aria E on the F511 cable does not mark an Aria II on its dongle as charging.

- An id plugged in but no mouse connected sets `State.error` (no config collection, no answer, or a CID/MID no
  Fantech group knows; same texts as compx_brands). A mouse of another Fantech group gets no error.

### Clashes

- 3554:F5D5 (Aria E dongle) = Press Play Spirit Pro dongle in `compx.rs`, which has no CID check. Not
  claimed; Aria E works over its cable.
- F500/F501/F511 are shared by several Fantech models, which the CID/MID check sorts out. None of the
  Fantech PIDs is in compx.rs or compx_brands.rs (a test checks this).

## JM03 / OemDrv family (inno.rs owns 25A7:FA7B/FA7C)

Cfg.ini of the Fantech OemDrv packages (build 2023-04-20, sha256 1c413bdc8a24…c943, not the Inno X1 build):

| Model | CID/MID | Sensor | Max DPI | Notes |
|---|---|---|---|---|
| Aria XD7 (Atomic / Huano / Kailh) | 0x04/0x03 | PAW3395 | 26000 | debounce default 12, LOD, auto sleep, motion sync |
| Helios Go XD5 | 0x04/0x01 | PAW3370 | 19000 | |
| Helios XD3V2 | 0x04/0x02 | PAW3370 | 19000 | debounce 4 |

Proven in this build:

- **PAW3395 encoder** (0x40D263): dpi ≥ 26100 → dpi/100 − 1 with mul = 1, else dpi/50 − 1. The writer
  (0x451DAF) sets flags = ((ycode>>8&0xF)<<2|mul)<<4 | ((xcode>>8&0xF)<<2|mul) and check = 0x55 − flags − x − y.
  This is the same as compx_brands P3395 for 100..26000.
- **PAW3370 encoder** (0x40D3B3), with flag byte m | m<<4:

  | DPI | Code | m |
  |---|---|---|
  | ≤ 10000 | dpi/50 − 1 | 0 |
  | ≤ 19000 | dpi/100 − 1 | 2 |
  | ≤ 20000 | dpi/100 − 1 | 1 |
  | ≤ 38000 | dpi/200 − 1 | 3 |

- **PAW3370 decoder** (0x40D61E): (code+1) × (bit1 ? 100 : 50) × (bit0 ? 2 : 1).

`inno.rs` connects first on FA7B/FA7C, so a separate driver cannot reach these mice. The proposal is to add
`(0x04, 0x03, "Fantech Aria XD7")` to `inno::MODELS`, since it uses the same P3395 path. The PAW3370 models
would need a PAW3370 codec in inno.rs. The transport of this OemDrv build (feature report 8 on FF02, input
report 9 on FF01, CheckPsd) was compared with the Inno X1 build from its imports and strings, but not
disassembled again.

## Fantech models: full settings

Source: the 11 Compx packages of fantechworld.com (Shopify CDN), read statically: Config.ini, driver_sensor.h, the
English language file, the .NET app and HIDUsb.dll. Nothing was installed or run; the files were deleted afterwards.
**Not tested on a real mouse** (`verified: false`).

| Package | SHA-256 |
|---|---|
| Aria_E_XD7E_V1.0.0.43_240822.exe | `de939154c44d01ec…` |
| Aria_II_Pro_XD7V2P_Software_V1.1_24110700.exe | `4d159937d65d0212…` |
| Aria_II_XD7V2_Software_V1.0.0.43_24082200.exe | `ce07bfb282220076…` |
| Blake_S_Wireless_WGC5S_Software_V1.0.0.4_24062900.exe | `65e5e7446d1f71e2…` |
| Blake_Wireless_WGC5_Software_V1.0_230920.exe | `48110674897306c1…` |
| Crypto_Wireless_WGC3_Software_V1.0_23121800.exe | `bfdfbdeec65330b4…` |
| Helios_II_Pro_S_XD3V3_Software_V1.2.0.43_24103100.exe | `f9c533bf19af5f58…` |
| Helios_II_Pro_XD3V3_Software_V1.0_23092700.exe | `a2718cfbe5b11f24…` |
| Helios_II_XD3V3_Software_V1.0_23121900.setup.exe | `e8dabeee6c3c6dc9…` |
| Kanata_S_Wireless_WG9S_Software_V1.0.0.42_24081600.exe | `fe868bc22604b7b3…` |
| Teevolution_Teevolution_Helios_II_Pro_v1.0.0.4_2023.10.16_setup_1.exe | `da388b6109a1ddd0…` |

### Same write path as Noir

- HIDUsb.dll comes in three builds. The one in Blake S, Blake Wireless, Crypto Wireless, Helios II, Helios II Pro and
  Teevolution is byte for byte the Noir M1 Lite library (x86 and x64). The Blake S .NET app is Noir M1 Lite's but
  for one extra `set_Visible` call.
- The other two builds (Aria E / Aria II / Aria II Pro / Helios II Pro S, and Kanata S) write the same fields in
  CS_ProtocolDataCompareUpdate: the pairs 00, 02, 04, 06, 08, 0A, A9, AB (as 0/1), AD, AF, B1, B3, B5, B7, B9, the DPI
  records 0x0C+4n and colours 0x2C+4n (4 bytes each, through a helper instead of inline), the light pairs 4C..52, the
  buttons, shortcuts and 0x180-byte macro blocks. They also write a 7-byte light strip at 0xA0, which Wispmouse does not.
- The button menu (types 00..07, 0A, 0B; no 08 light or 09 profile in the main list), the macro editor, debounce 0..20 ms
  and the profile switch (`08 0E` / `08 0F`) are the same code and lists as Noir's.

### Per model (Config.ini, driver_sensor.h, language file)

| Model | Stages | Battery shown | Sensor page | LOD / motion sync | Angle, ripple, mode, performance | Time list | DPI light | DPI lock 100 |
|---|---|---|---|---|---|---|---|---|
| Helios II Pro, Teevolution | 4 | no | `_3In1` | yes | yes | old | yes | no |
| Helios II | 4 | no | `_3In1` | yes | yes | old | yes | yes |
| Helios II Pro S | 4 | no | `_3In1` | yes | yes | new | yes | yes |
| Aria II, Aria II Pro | 4 | yes | `_3In1` | yes | yes | new | yes | yes |
| Blake S | 7 | yes | `_3In1` | no | yes | 1 min only | yes | no |
| Kanata S | 5 | yes | `_3In1` | no | yes | new | yes | yes |
| Aria E | 4 | yes | `_3In1` | no | yes | new | yes | yes |
| Blake Wireless | 7 | no | `_2In1` | no | no | - | yes | no |
| Crypto Wireless | 5 | no | `_2In1` | no | no | - | colours only (`SensorUI[2] 0`) | no |

- LOD (0x0A): 1 = 1 mm, 2 = 2 mm. The list also has 0.7 mm (3), but `_3In1.UpdateUI` removes it for every sensor except
  a 3950, so it is never offered.
- Performance time (0xB7), in 10 s units: new builds 3, 6, 12, 30, 60, 90; old (1.0.0.4) 3, 6, 30 .. 240; Blake S 6.
- Sensor mode (0xB9) is locked on a cable and above 1000 Hz, as for Noir.
- Upper DPIRange (Config.ini): Blake S, Kanata S, Aria E `50,10000,50,10100,12000,100,0x22`; Blake Wireless, Crypto
  Wireless `200,5000,100,5200,10000,200,0x11`, the same as Noir M1 Nex / M1 Lite. `DPIControl.ValueToDPI` is the same
  IL in all five apps for that range (the newer builds only add a PAW3950 branch), so these model groups use Noir's
  `EXT_M1NEX` / `EXT_M1LITE`: up to 12000 (PAW3311) and 10000 (PAW3325).
- Light-off timer `allLedOffTime` (0xAD, extra `light_off_time`, 10 s units: 1, 3, 6, 30, 60 .. 240, the same list
  everywhere) and "light off while moving" `moveOffLedEnable` (0xB3, extra `light_off_moving`, 0/1). Both sit on the
  light page, which `FormMain.UIInit` removes when `DisplayLight` is 0 (tab 3 = `tabPage_Light`). So: Crypto Wireless and
  Kanata S have both; Aria E has the timer only (`CustomSetting.UpdateUI` puts `UC_Light` on the settings page when
  `DisplayLight` is 0, newer builds); Blake S, Blake Wireless (old build) have neither. Aria II, Aria II Pro and
  Helios II Pro S (newer builds) were not re-read for this, so they stay without the timer.
- DPI lock: the record holds the sensor's code of the DPI the menu names (PAW3395: dpi/50 − 1).

### Driver (fantech.rs)

The registered groups `fantech-3395/3311/3325` stay; once CID/MID names the mouse, the driver switches to that model's
group (`Group::model`), which has the caps above under the same id and USB ids. Before that, and for an unknown model,
it writes polling, stage and DPI only, as before.

### Not done

- Light strip (0xA0..0xA7, `DisplayLight 1`: Crypto Wireless, Kanata S): a second light zone, which the Light contract
  has no place for; the old and new libraries also write it with different lengths (8 / 7 bytes).
- Light-off timer on Aria II, Aria II Pro, Helios II Pro S: not re-read (see above).
- 2000 / 4000 Hz: only Helios II Pro (CID 13 / MID 1, dongles F521 / F523), up to what the type byte of the dongle's
  answer allows (byte 12, as in `compx-brands-protocol.md`). Other models: still KEEP, never written. 8000 Hz never: no
  such unit was tested.
- The Aria E dongle F5D5 (clash with compx.rs).
- Advanced page (long range, mousepad calibration, 4K dongle RGB): forbidden or not proven.

## Noir M1 Nex / M1 Lite: full settings

Source: Noir's own two packages from noirgear.com, read statically (never installed or run, deleted afterwards).

| Package | Size | SHA-256 |
|---|---|---|
| M1 Nex | 5,801,803 | `366e85ee268c02608d63b60c63947db5e7f48d23417e4d44f5e268cf5d74f189` |
| M1 Lite | 5,788,481 | `afb4231c27c21e41d5d0a801d775c6046dab1a8e20c74275ab55cf73eb7530bf` |

Both are "Mouse Drive Beta" 1.0.0.4 (.NET) with their own HIDUsb.dll. The two libraries write the same addresses, and
the handlers for buttons, stages and light in the two apps are identical. **Not tested on a real mouse.**

### What each model has

| | M1 Nex (PAW3311) | M1 Lite (PAW3325) |
|---|---|---|
| Stages (0x02) | 1..7 (`DPIMaxGrade 7`) | 1..7 |
| Debounce (0xA9) | 0..20 ms | 0..20 ms |
| Angle snap 0xAF, ripple 0xB1 | yes | no |
| Sensor mode 0xB9 (0 LP, 1 HP) | yes, locked on a cable and above 1000 Hz | no |
| Performance 0xB5, time 0xB7 (10 s units) | 3, 6, 30, 60 .. 240 | no control in its `_2In1` page |
| DPI light | yes | yes |
| Buttons, macros, profiles | yes | yes |
| LOD 0x0A, motion sync 0xAB, light-off time 0xAD, light strip 0xA0 / 0xA7, move-off light 0xB3 | no control | no control |

The app labels 0xB5 / 0xB7 "Sleep Mode" (Nex) or "Peak Performance" (Lite), but describes both as "sensor is in maximum
performance mode". Wispmouse uses the second meaning, as `compx.rs` does for the same addresses.

### Records

- Pair: `[v, 0x55 - v]`, one frame each. Order in one update: settings, DPI, colours, light, button records, shortcuts, macros.
- Stage colour: 0x2C + 4n, `[r, g, b, ck]`.
- Light: 0x4C effect (1 steady, 2 "Flicker"), 0x4E brightness (levels 1..10 = 16, 30, 60, 90, 128, 150, 180, 210, 230, 255),
  0x50 speed 1..5, 0x52 on/off. Off writes 0x52 only.
- Button: 0x60 + 4 x key, `[type, p1, p2, ck]`; keys 0..5 = left, right, middle, back, forward, DPI. The menu has types 00, 01, 02, 03,
  04 (fire key, 10..255 ms, 0..3 clicks), 05 (keys, media), 06 (macro), 07 (polling), 0A (DPI lock), 0B (wheel).
  It has no 08 (light) and no 09 (profile), so Wispmouse offers neither.
- DPI lock: `0A code 00`, code = the sensor table's code of that DPI. 200..1200 by 100. The Lite menu also lists 100, which is not
  in its table (the app then writes nothing new), so it is left out.
- Shortcut: 0x100 + 0x20 x key, and macro: 0x300 + 0x180 x slot. Same blocks as `compx_keys.rs`. The library cuts them in
  10-byte frames from the start of the block and not at 256-byte pages; the last frame has the remaining length.
- Macro: 2..70 events, repeat 1..250, or FD (until the same key), FE (while held), FF (until any key).

### Profiles

`08 0E` asks, reply [6] = current (0-based). `08 0F 00 00 00 01 n` switches. The app shows four profiles only when the
0x0E reply carries data ([5] > 0); Wispmouse does the same and hides them otherwise. Status event [6] bit 2 = profile changed.

### Open points

- The app always stores the macro of key k in slot k. That the mouse takes the slot from p1 (so another button can play it)
  follows from the record and from the other Compx mice, but this app does not prove it.
- Which of the two mice answer 0x0E with data is only known from a real mouse.
- The app sends `08 02` (driver status) on connect; nothing it writes was seen to depend on it, so it is not sent.
