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
**Wispmouse writes only polling (0x00), stage (0x04) and DPI records**, each exactly as one of these frames.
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
  PAW3325 5200..10000 with 0x11) is not in the table and stays unsupported; such a record shows as unknown
  and is never rewritten. The tables are the same in all 11 Compx installers (md5 checked); they are copied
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
