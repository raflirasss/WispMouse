# ATK and VXE (VGN) on the Compx chip, and what MCHOSE uses instead

Driver: `app/src-tauri/src/driver/compx_brands.rs`. Status: **beta** (`verified: false`). It is built from official
software only. Nobody has tested it on a real mouse yet. Nothing was sent to any device while writing it.

## Sources (static analysis only, nothing was run or installed)

1. **ATK V HUB web** (`hub.atk.pro`, build 3.2.36, files under `bpcdn.atkgear.com/hub-v3/production/3.2.36/static/`).
   ATK's and VXE's own pages send users of both brands there ("configure your ATK & VXE devices"). The Vite bundle
   (66 files, about 14 MB) was saved as text and read with grep and Python. Files that matter:
   `filter-QV_QQ2H9.js` (Compx device list, frame classes, encoders) and `useDevice-DCF5R_1-.js` (UI options),
   `mouse-skins-BCeyFsbQ.js` (DPI limits per sensor). All downloads were deleted afterwards.
2. **MCHOSE M HUB web**: see the MCHOSE section below (it turned out not to be Compx).

No vendor code is copied into Wispmouse. This file describes the protocol in our own words.

## ATK / VXE: two families in one hub

| Family (hub `solutionProvider`) | Usage page | Protocol | In Wispmouse |
|---|---|---|---|
| `COMPX`: 166 mice by CID/MID, 45 receivers, VID 0x373B (ATK) and 0x3554 (Compx) | FF04, usage 2 | Spirit Pro protocol (below) | yes, 4 sensor groups |
| `BITMOUSE`: VXE V3, R1 S NK, ATK A9 3.0 / Pro Max 2.0 NK and other newer "NK" mice | FF05, usage 1 | other framing (reply matched on byte 5) | no (later) |

## Compx frames (same as `spiritpro-protocol.md`)

Output and input report ID 8, 17 bytes including the ID: `08 cmd 00 addrHi addrLo len data[10] ck`.
The hub builds the 16 bytes after the ID and sets `ck = 85 - sum([8, bytes 0..14]) & 0xFF`, which is the same as the
Spirit Pro checksum. A reply echoes `cmd` (the hub matches on that byte). The hub waits up to 3 s.

Hub command enum (all codes from the bundle):

| cmd | name in hub | Wispmouse |
|---|---|---|
| 03 | GetWirelessMouseOnline | sends. Reply [6] == 1 = online. The hub asks it for **every** mouse connection, cable too |
| 04 | GetBatteryLevel | sends. [6] percent, [7] 1 = charging, [8..9] mV big-endian |
| 08 | GetEEPROM | sends, len 1..10, inside 0–189, the shortcuts (0x100–0x1BF), the macros (0x300–0x14FF) or the PAW3955 records below |
| 07 | SetEEPROM | sends, only the hub's blocks below |
| 01 | DownLoadData | sends: 4 bytes of our choice + 4 zeros. The reply's [12] is the connection type (see Polling) |
| 0E / 0F | get / set config profile | sends. [6] = profile, 0-based; set has len 1 and one of 0..3 |
| 10 | GetMouseCIDMID | sends. [6] CID, [7] MID, [12..15] unique id. Identifies the model |
| 12 | GetMouseVersion | sends. [6].[7] shown as hex, [8] bit 0 = turn-around/13K feature |
| 1D | GetDongleVersion | sends (PAW3955 Master and the report). [6].[7] as hex |
| 17 / 16 | get / set far-distance mode ("Ultra Long Range") | sends on a PAW3955 Master. [6] = 0/1, set has len 10 |
| 15 / 14 | get / set 4K-RGB mode | sends on a PAW3955 Master behind a `singleRgb` receiver. [6] = 0 off, 1 polling rate, 2 battery, 3 low battery, set has len 10 |
| 0A | ReportMouseStatus | receives. [6] bit 0 DPI, bit 1 polling, bit 2 profile, bit 3 DPI light, bit 6 battery |
| 02 DownLoadDriverStatus, 05/06/13 pairing, 09 RestoreFactory, 0D EnterUSBUpgradeMode, 18/19 full-RGB dongle light, 5A/5B upgrade reports | | **never** |

## Which collection (2026-12-22)

The hub filters devices by FF04 / usage 2 and calls `sendReport(8, ...)`. WebHID shows one device with all collections of
the interface, and the browser sends to the one that has report 8. On Windows every collection has its own path, so
Wispmouse has to pick it. A real A9 Plus NK, on its cable (373B:1115) and behind its receiver (373B:10C9), has (OpenMouse
`captures/atk-a9-plus-nk` @f9aa90b):

| Collection | Reports |
|---|---|
| 000C / 1 | input 05 |
| FF02 / 2 | input and output 13 (19 bytes) |
| FF02 / 2 | input and output **08** (16 bytes): the config channel |
| FF04 / 2 | feature 06 only |

Up to 1.0.6 the driver wrote to FF04, which has no output report: Windows refuses that with code 1
(ERROR_INVALID_FUNCTION). OpenMouse also used FF02 / 2 on an X1 PRO MAX, an A9 Ultimate and a VXE R1SE+. `config_channels`
takes FF02 / 2 or FF04 / 2 with 17-byte input and output reports, on a device that has the hub's FF04 / 2.

## Model identification

The hub reads CID/MID (cmd 10) and looks it up in its table `CompxFiltersCustomMap` (built from every non-receiver
filter; a later entry with the same CID/MID wins). The sensor in that entry decides the DPI encoding and the
limits. Many mice share one PID (for example 3554:F58C holds VXE R1 PRO, R1 PRO MAX and others), so the PID alone is
not enough. Wispmouse does the same: it opens the collection with report 8 (see "Which collection"), checks online (03), asks CID/MID (10) and takes
the mouse only if its sensor belongs to that driver group. An unknown CID/MID is never written to.

## Settings image (flash)

Each value is stored as `[v, 0x55 - v]`. Addresses from the hub enum `Address`:

| Addr | Field (hub name) | Values (hub UI) | Wispmouse |
|---|---|---|---|
| 0 | reportRate | 1/2/4/8 = 1000/500/250/125 Hz; 16/32/64 = 2K/4K/8K | 125–8000 (by connection); a model in no list up to 4000 |
| 2 | maxDpi (= stage count) | 1..8 | read only; written on a PAW3955 Master |
| 4 | currentDpi (active stage, 0-based) | | yes |
| 6 | bhop (×10 ms), "Scroll Wheel Anti-Mistouch" | 0, 100..1000 ms | PAW3955 Master with CID 1 (steps of 50); else kept as read |
| 8 | buttonOperationMode (bit 7 DPI toggle, bits 0–1 fast trigger) | | kept as read |
| 10 | silentHeight (LOD) | see LOD below | yes |
| 12 + 4n | dpi1..dpi8: `[x, y, flags, ck]` | see DPI below | yes, all 8 |
| 44 + 4n | dpi1Color..dpi8Color: `[r, g, b, ck]` | | yes |
| 76, 78, 80, 82 | DPI light: effect, brightness, speed, enable | see DPI light below | yes |
| 84–95 | other lamps | | never |
| 96 + 4i | buttons, 4 bytes each | see Buttons below | 2nd to 6th, never the left button |
| 160 | decoration light | | never |
| 256 + 32i, 768 + 384n | shortcuts, macros | see below | yes |
| 169 | stabilizationTime (debounce, ms) | 0, 1, 2, 4, 8, 15, 20 (no 0 on `noZeroKeyDebounce` mice) | yes |
| 171 | motionSync | 0/1 | yes |
| 173 | closeLedTime (sleep, seconds / 10) | 30 s, 1, 2, 3, 5, 20, 25, 30 min | yes |
| 175 | linearCorrection (angle snapping) | 0/1 | yes |
| 177 | rippleControl | 0/1 | yes |
| 179 | moveCloseLights | | never |
| 181, 183 | sensorEnable, sensorTime (×10 s) | | kept as read; a sleep change on a PAW3955 Master sets 1 and the same time, as the hub does |
| 185 | sensorModel | 0 basic, 1 competitive; 2 (20K "max") and 3 (13K) only on mice the hub's server data allows; 2 without a check on CID 1 | 0/1; 2 on a PAW3955 Master with CID 1 |
| 187 | rfTxTime | | never |
| 189 | angle (sensor angle, i8) + switch | −30..30 | PAW3955 Master with CID 1 |
| 227 | rollingDelay (wheel debounce) | | never (options not proven) |
| 6912 + 6n | PAW3955 DPI rows | see DPI below | PAW3955 Master |
| 6960 | dynamic sensitivity: switch, curve | curve 0 classic, 1 natural, 2 jump, 3 custom | 0..2 |
| 6964–6983 | points of the custom curve | | never |
| 6984 | center point: switch, position | 0..100 = 0..100, 101..200 = −1..−100 | yes |
| 6992 | center point with x and y (`SensorCenterPointV2`, 4 mice) | | never |

### Blocks the hub writes (and the only writes Wispmouse sends)

| Block | Hub class | Contents |
|---|---|---|
| 0, len 10 | `MouseReportRateDpi` | rate, count, stage, bhop, button mode |
| 10, len 2 | `SilentHeight` | LOD |
| 12 / 20 / 28 / 36, len 8 | `MouseDpiValues` | two DPI stages per write |
| 44 / 52 / 60 / 68, len 8 | DPI colours | two stage colours per write |
| 76, len 8 | DPI light | effect, brightness, speed, enable |
| 96 + 4i, len 4 | `setKey` | one button |
| 256 + 32i (+ 10), len 10 | `setShortcutAction` | a key combination or media key |
| 768 + 384n + 10k, len 10 | `setMacro` | one macro, in order |
| 169, len 10 | `MouseFunction` | debounce, motion sync, sleep, linear correction, ripple |
| 181, len 6 | `MousePerformance` | sensor sleep enable, sensor sleep time, sensor mode |

Wispmouse reads the image first, changes only its own fields and writes the whole block back, so bytes it does not
manage (bhop, button mode, the other stage of a DPI pair, sensor sleep) go back exactly as read. The whitelist also
checks block contents: valid `[v, ck]` pairs in every managed and kept field, polling code 1/2/4/8/16/32 only, stage
count 1..8 and stage below the count, debounce one of 0/1/2/4/8/15/20, sleep one of the hub's codes
(3, 6, 12, 18, 30, 120, 150, 180), sensor mode 0..2, LOD 1..11, both DPI records with valid check
bytes. `Group::patch` runs every block through the same whitelist first, so a stored value it would refuse gives a clear error instead of a frame error.

### Reading safely

- Replies echo `cmd`; whether they also echo addr/len (bytes 3..5) is **not proven** (the hub matches on cmd only).
  A late reply (a short try that gave up) or the ATK HUB web page reading the same mouse at the same time could put
  another address's bytes into a chunk. So `apply_settings` reads the image twice (the `fresh_settings` read counts
  as one when it is under 2 s old) and writes nothing unless both reads agree byte for byte. Once a read-only
  hardware check shows the echo, set `REPLY_ECHOES_ADDR` and flash replies for another address are refused.
- **Close the ATK HUB web page while Wispmouse runs.** It is a browser tab (WebHID), so it cannot be found by process
  name like an official exe, and both see every input report of the FF04 collection.
- One-field changes (tray stage / polling, battery saver) start from a fresh image read (`fresh_settings`), never
  from State. Status event bit 0 re-reads the stage; bits 1 (polling) and 3 (light) re-read the image, bit 2
  (profile) everything. A re-read that is not answered is tried again (short tries, every 10 s) until State is current.
- `apply_settings` never writes on top of a State known to be stale. Before its reads (after the CID/MID check) and
  again after them (a status event that arrives during a read keeps its bits), it checks: a re-read pending, or
  status bit 0–3 not handled yet. Then it reads the image into State (event `Changed`), clears those flags only
  after State holds the new image, and refuses with "Setting di mouse baru berubah; cek lagi lalu terapkan." (the
  user checks and applies again). A failed re-read leaves the flags pending. Every read State is set from (full
  read, `fresh_settings`, read-back) clears the status bits that came before it, so a tray stage / polling change
  built from the `fresh_settings` image is not stale.
- CID/MID is asked again on every full read (probe / wake-up), on the battery tick and before every write. Another
  mouse paired to the same receiver releases the device, so it is identified again (with its own sensor encoding).
- `connect()` tries every config collection of a (VID, PID), so a second receiver with the same PID is not hidden by a
  first one whose mouse sleeps.

### Values Wispmouse cannot show

Both are explicit unknowns: `rate_idx` / `active_stage` = 0 (`KEEP`) in State, nothing selected. In a request, 0
keeps the stored value exactly as read; 1..n is always an explicit pick, compared with the STORED value (not with
what is shown) and written when it differs. `check_settings` wants 1..n, so apply_settings checks a copy in which a
0 field gets a stand-in value (only for the check).

- An unreadable polling pair: `rate_idx` 0; picking a rate writes it. The same for 8000 Hz (code 64, set by the hub) on a
  model that is in no list: that code is never written there, so block 0 (polling + stage) is refused while it keeps it
  and a stage change needs another polling pick first. The other blocks never touch block 0, so they still work.
- A stored stage that is not below the count, or an unreadable pair: `active_stage` 0, kept unless a stage is picked.
- A DPI record that does not decode: that `dpi[n]` is 0, kept unless a DPI is typed for it (no 800 stand-in). An
  unreadable debounce still shows 4 ms (0 ms is a real value, so there is no KEEP for it); it is only written when
  another value is picked.

### Connect and writes (2026-12-15)

- Cable flag (charging): a cable id counts only if its path did not answer as another mouse (same rule as Fantech).
- A block write that is not answered partway through an apply marks a re-read as pending, so the next apply reads
  the mouse into State before writing anything.
- An id plugged in but no mouse connected sets `State.error`: no FF04 collection ("interface konfigurasinya tidak
  ditemukan"), no answer ("tidak menjawab (tidur?)"), or a CID/MID no ATK group knows ("model CID x/MID y belum
  didukung"). A CID/MID another ATK group takes gets no error (that group connects it).

### DPI encoding per sensor (hub functions)

`code` is 10 bits: low byte in `x` (and `y`), bits 8–9 in flags bits 2–3 (x) and 6–7 (y). Wispmouse always writes
x = y; it reads x.

| Sensor (hub) | Range (hub table) | Encoding |
|---|---|---|
| PAW3395, PAW3395 Ultra | 100–30000 / 50 | `code = dpi/50 - 1`, flags 0 (same as Spirit Pro) |
| PAW3950, PAW3950DM | 50–36000 / 50 | ≤ 30000 as above; above: `code = dpi/100 - 1`, flags `0x11` (step 100) |
| CORE26K | 50–26000 / 50 | `code = dpi/50 - 1`, flags 0 |
| PAW3950 Ultra | 10–42000, steps 10 (≤ 10000), 50 (≤ 30000), 100 | ≤ 10000: `code = dpi/10 - 1`; ≤ 30000: `code = (dpi - 10050)/50`, flags `0x22`; above: `code = (dpi/2 - 10050)/50`, flags `0x33` |
| PAW3311, PAW3395SE, PAW3315 | 15000/18000/16000 | lookup tables (not arithmetic): **not supported yet** |
| PAW3955 MASTER | 1–50000, steps 1 (< 40000), 2 | 8 rows at 6912: `[x lo, x hi, y lo, y hi, flags, ck]`, value − 1; from 40000 up halved with flags `0x11` |

A PAW3955 row is read like the hub reads it: 6 bytes, one row per request. The hub only warns about a wrong check byte and
lets X and Y differ, so Wispmouse shows X in both cases. A row of all FF or 00, or outside 1–50000, shows no DPI for that
stage only. A stage that is not changed is never rewritten; a changed one gets a clean row with X = Y.

Test vectors in the driver were computed with a line-by-line copy of the hub's JS encoders, e.g. PAW3395 26000 →
`07 07 88 BF` (identical to the Spirit Pro), PAW3950 Ultra 10050 → `00 00 22 33`, 42000 → `DB DB 33 6C`.

### LOD (address 10)

- PAW3395 / 3395 Ultra / 3395SE / CORE26K / 3950 / 3950DM (`SilenceHeight`): 1 = 1 mm, 2 = 2 mm, and on PAW3950 /
  3950DM also 3 = 0.7 mm.
- PAW3950 Ultra / 3955 MASTER (`SilenceHeightUltimate`): 1..11 = 0.7..1.7 mm in 0.1 mm steps.

### Polling by connection

The hub decides which rates to offer from the connection type in the reply to cmd 01, not from the model.

| Type | Connection | Hub offers above 1000 Hz | Wispmouse maximum |
|---|---|---|---|
| 0 / 2 | 1K receiver / cable | – | 1000 |
| 4 | 2K receiver | 2000 | 2000 |
| 1 | 4K receiver | 2000, 4000 | 4000 |
| 3 / 5 | 8K cable / receiver | 2000, 4000, 8000 | 8000 |
| 6 / 7 | 2K / 4K cable | – | 1000 |

No answer or an unknown type counts as 1000. A rate the connection does not take is refused. A 2000 or 4000 Hz that a
faster receiver left in the mouse is shown and kept as read.

### DPI light

Effect 1 steady, 2 breathing. Brightness 16 / 128 / 255 and speed 1 / 3 / 5 for the hub's three levels. Off = enable 0
with the effect bytes `00 00`. The hub shows no DPI light (`dpiRgb: false`) for 24 of the 98 mice: `NO_LIGHT`.

### Buttons, shortcuts, macros

Same places and event bytes as on the Spirit Pro (`spiritpro-keys.md`). The differences:

- Six buttons (left, right, middle, back, forward, bottom). 19 mice have no bottom button: `NO_BOTTOM_BUTTON`.
- Record `[class, p1, p2, ck]`: 1 mouse key, 2 DPI, 3 tilt, 4 fire key, 5 shortcut, 6 macro (`slot, repeat`), 9 profile
  (`A1`–`A4` pick one, `FF` next), 11 wheel. Disabled is `01 00 00`. The hub does not offer class 7 (polling) or
  8 (light) here, so neither do we.
- A combination is released in the order it was pressed. At most three keys.
- The shortcut or macro is written first, the button record last.
- 12 macros of 2–70 events, at least 1 ms each. The block starts with `08`, eight `02` and 22 `FF`, where the Spirit Pro
  has a name. The hub's last 10-byte frame of a 70-event macro runs 6 bytes into the next slot; ours stops at the end.
- No session frame goes around these writes.

Before the first light, button or macro write the mouse's memory is saved to a file. Button and macro writes are read
back and put back when one fails. A write without a reply is read back first: it counts as done when the bytes are there. Every write first checks the mouse and its profile.

### Profiles

Four (0E reads, 0F selects). The hub waits 500 ms and reads everything again, and so does Wispmouse.

## Driver groups in Wispmouse

| Group (`caps.id`) | Sensors | Mice |
|---|---|---|
| `atk-3395` | PAW3395, PAW3395 Ultra | 39 CID/MIDs: VXE R1 / R1 PRO / R1 PRO MAX / R1 Ultra, ATK Dragonfly F1 PRO / MAX / MOBA / F1S, MAD R, A9 Pro Max, X1/F1/U2/A9 Ultra Max 2.0, … |
| `atk-3950` | PAW3950, PAW3950DM | 12: ATK X1 / F1 / Z1 PRO (MAX), U2 Ultra, U2 MINI, Y9 PRO MAX, MAD R MAJOR (+), X1 Ultra Max 2.0 (DM) |
| `atk-26k` | CORE26K | 2: VXE R1SE+, R1SE+ Silent |
| `atk-3950u` | PAW3950 Ultra | 45: ATK X1 / F1 / A9 / U2 / Z1 / Ghost / Duckbill Ultimate, EXTREME, Ultra, ZERO (EX), Flow 7, MAD R+, VXE R1 (PRO) 3950U revisions, … |
| `atk-3955` | PAW3955 Master | 40: ATK A9 Air + (1,40 and 1,54), A9 Mini + / Ultimate +, X1 / F1 / U2 / Z1 / Ghost / ZERO EX +, PHANTOM, ARC 01, A9 / X1 MAG, … (six have no name in the hub) |

Each group's `usb_ids` = the wired PIDs of its mice + all 45 receivers (any receiver can hold any of them). None of
these IDs is a Press Play ID. The full table (CID, MID, name, sensor) is at the bottom of `compx_brands.rs`, generated
from the hub's filter list.

### What a PAW3955 Master offers (`caps_3955`)

From the hub's conditions (3.2.37, static reading). Not verified on a real mouse; one report from an A9 Air + proves reading.

| Setting | Offered on |
|---|---|
| Sensor mode MAX, sensor angle, bhop | CID 1 (the hub asks nothing else there; on CID 2 it asks its server) |
| Dynamic sensitivity | all but 2,134 and 2,135 |
| Center point | the same, without the four mice with the x/y record |
| Long range | all |
| Receiver light | behind the nine `singleRgb` receivers, among them 373B:1278 |

A setting whose bytes have no valid check in the mouse is not shown and not written: its firmware may not have it. The report
("Bacaan driver") reads all of this and never writes; it leaves out the unique id of cmd 10.

## Left out on purpose

- 8000 Hz on a model that is in no list. Changing the number of DPI stages, except on a PAW3955 Master.
- Sensor modes 2/3 (20K/13K "max") on the other groups: the hub gates them on server-side upgrade data and firmware
  version. Mode 3 also needs a feature bit; it is offered nowhere.
- On the other groups also: sensor angle, bhop, far-distance mode and the receiver light.
- Custom dynamic-sensitivity curve, center point with x and y, fast trigger, DPI toggle, turn-around, wheel debounce (227: the hub
  has no control for it), decoration light, full-RGB receiver light.
- Never: pairing, factory reset, firmware upgrade.
- Table-encoded sensors (PAW3311, PAW3395SE, PAW3315) and the BITMOUSE (FF05) family.
- `official_exe`: the ATK HUB desktop client's process name is not proven. The web hub needs no exe, so it is `None`.

## MCHOSE: not Compx (no driver yet)

Source: the official **M HUB Web** (`www.mchose.com.cn`, linked from mchose.store's "M HUB" page), Vite bundle
`assets/main-BRswlgtn.js` plus the G-series sub-app `gmouse/…/412.9d321b566a7153f9.js`, read as text only. The bundle
has no version string; file names and sha256 hashes identify the build in the full spec.

None of the MCHOSE mice use the Compx protocol (no report 8, no 17-byte frame, no `0x55 - sum`, no `[v, 0x55-v]`
image). The hub has three families:

| Family | Models (examples) | Transport | Frame |
|---|---|---|---|
| MC ("newMouse") | A5 V3 Pro / Ultra / Ultra+, K7 V2, A7 V3, A7 Magnetic, K5 V2, R7 Ultra, V7 (Pro), G3 V3, G3 S | output + input report 0x4D, 64 bytes | `4D 01 01 len cmdLo cmdHi 00 00 data… xor`, command IDs 0x00xx read / 0x01xx write / 0x09xx system |
| RY (legacy) | M7, L7, A7 / A7 V2, A7X, K7 Ultra, A5 V3, A5 V2 Ultra, G3 Ultra, AX5 V2 | feature reports 0x11 (20 B) / 0x12 (64 B) | `[cmd, fields…]`, every byte XOR 0xFF, no checksum |
| G | G3 V2 (Pro), G3 A, G7 (Pro), A7e (Pro) | report 0, 64 bytes | `55 cmd …`, reply `AA cmd …`, whole config block |

VIDs: 0x3837 (MCHOSE), 0x5253, 0x41E4, 0x0BDA; usage pages 0xFF01 / 0xFF0B. DPI is a plain uint16 in all three.
Each family needs its own driver (`mchose.rs` or one file per family). The full spec (command tables, encodings,
blacklist, open questions) is in the hand-over notes as `mchose-spec.md`. Open before writing the driver: which
interface (FF01 or FF0B) carries the reports per PID, sleep units, and PID 0x4042, which is used by both an MC and
a G mouse.

## Check first on real hardware (read only)

1. Done 2026-12-22 from OpenMouse's captures: report 8 (17 bytes, in and out) is on FF02 / 2, not on FF04.
2. Online (03), CID/MID (10), version (12), battery (04) and a full image read (0..189) answer as described. Note
   whether flash read replies carry the request's addr and len in bytes 3..5 (then set `REPLY_ECHOES_ADDR`).
3. The CID/MID found is in the table and its sensor matches the mouse.
4. The connection type (cmd 01, [12]) matches the receiver or cable, and 0E gives the active profile.
5. Only then try one write (one DPI pair) and read it back. Then a light change, one button, one shortcut and one macro.
   After those set `verified: true` for that group.
