# Dell mice: protocol notes (MS900 first)

Driver: `app/src-tauri/src/driver/dell.rs`. Everything here comes from Dell's own software, read **statically**: nothing
was installed, run or connected, and no report was sent to any device while it was written.

## Sources (all from dell.com, MS900 support page, Drivers & Downloads)

| File | What | Used for |
|---|---|---|
| `DDPM-Setup_2.4.0.17.exe` (dl.dell.com/FOLDER15207773M) | Dell Display and Peripheral Manager 2.4.0.17. InstallShield → IS cabinet → `Setup-x64-DPeM-Core.exe` (NSIS) → Qt6 plugins | every frame |
| ↳ `com.dell.DPM.Plugin.PhysicalDevice.Dongle.dll` | receiver (RF) protocol | frame format, all commands |
| ↳ `com.dell.DPM.Plugin.LogicalDevice.MS900.dll` | MS900 logic ("Dell Pro Premium Mouse") | which commands the MS900 uses, DPI path |
| ↳ `com.dell.DPM.Plugin.PhysicalDevice.Bluetooth.dll` | BLE protocol | documented only |
| ↳ `DPMService.exe` | device discovery | usage page / report filter |
| `FWUpdaterApp_V0071.exe` (dl.dell.com/FOLDER11832179M) | MS900 Firmware Update Utility (.NET) | VID/PID |

Addresses below are virtual addresses in those DLLs (image base 0x180000000).

## IDs

From `FWUpdaterApp_V0071.exe`, `MainWindow` constructor: `new DEVICE_ID(0x413C, 0x211B, BLE_TYPE=0)` and
`new DEVICE_ID(0x413C, 0x2119, USB_TYPE=1)`, UI text "Make sure only 1 RF dongle is attached" / "Connect ONLY one MS900".

| Connection | VID:PID | Status in Wispmouse |
|---|---|---|
| Dell Secure Link USB receiver (RF dongle) | 413C:2119 | **driver** (`dell-ms900`, `dell-receiver`) |
| MS900 over Bluetooth LE | 413C:211B | documented, not opened (see open questions) |
| MS900 USB-C cable | not found | DDPM has no PID table; the FW updater only lists the two above |

DDPM itself has **no PID list**: `DPMService.exe` (0x140126D10) accepts any HID collection with usage page 0xFF01,
usage 1, whose feature report ID is 0x08 (receiver) or 0x12 (Bluetooth) with feature length 32 or 16. Receiver name
(Dongle.dll 0x18000EFE0): generation ≥ 3 → "Dell Secure Link Receiver", else "Dell Universal Receiver".

No other driver in Wispmouse uses VID 413C, so there is no clash.

## Receiver (RF) frames

- Builder 0x180007C10: 32-byte feature report, zero-filled, `08 cmd data…` (data ≤ 30 bytes).
- Transfer 0x1800075F0: `HidD_SetFeature`-style IOCTL 0xB0191 with the frame, then IOCTL 0xB0192 (GET_FEATURE) with
  `08 00 …`. Valid when `reply[0] == 0x08 && reply[1] == cmd`.

| Cmd | Function | Frame | Reply | Wispmouse |
|---|---|---|---|---|
| 0x01 | version, 0x1800059A0 | `08 01` | [2] multilink ver, [3..5] fw, [0x1F] ≠ 0 → 0x0C supported | sent |
| 0x0C | ext capability, 0x1800059A0 | `08 0C` | [2] exCapability, [3]/[4] odm id, **[5] generation** | sent |
| 0x02 | paired count, 0x180005F20 | `08 02` | [2] count | not used |
| 0x03 | paired device info, 0x180005FF0 | `08 03 idx` (idx 1..6) | [2]==idx, [3] type 1 kb / 2 mouse, [4] capability (raw when gen ≥ 3, else (b>>1)&7), [5..7] device id, [8..] name C-string ("MS900"), [0x1C..0x1D] vendor id LE | sent |
| 0x04 | pairing control, 0x180006600 | — | — | **forbidden** |
| 0x06 | unpair, 0x1800066F0 | — | — | **forbidden** |
| 0x05 / 0x08 / 0x0B / 0x0D / 0x0E | pairing status / working status / … / host name | — | — | not used |
| 0x10 | battery, 0x1800067B0 | `08 10 idx` | [2]==idx, [3] signed level (<0 → unknown, >100 → 100), [4] chargingStatusAndState (meaning unknown) | sent |
| 0x11 | set DPI level (gen < 3 only), 0x180006DA0 | `08 11 idx level` | — | **not sent** |
| 0x12 | get DPI level, 0x180006EB0 | `08 12 idx` | [3] level | not used |
| 0x13 | setSetting (gen ≥ 3), 0x180007260 | `08 13 idx type len data…` (len ≤ 16) | [4] sequence | DPI only |
| 0x14 | getSetting, 0x1800074D0 | `08 14 idx type` | data from byte 5 | DPI read only |
| 0xFF | internal, 0x180007CE0 | `08 FF sub…` (SET only, no reply read); sub 01 = button takeover, see below | — | **never** |

### Settings (types in `onSettingConformationEvent`, 0x180017BA0)

| Type | Meaning | Data |
|---|---|---|
| 0x0D | DPI value | u16 LE |
| 0x10 | report rate | u16 LE (not used) |
| 0x12 | backlight | (not used) |
| 0x7A | granular DPI (sub 1: active slot / DPI button; sub 2: 5×u16 slots) | (not used) |
| 0x7B | scroll inversion | (not used) |
| \|0x80 | read / query of that type | |

`getDeviceSetting` (0x180017870) sends getSetting with `type | 0x80`. If reply[3] or reply[4] is 0 ("Setting not found
in dongle catch") it sends `08 13 idx (type|0x80) 00` so the receiver asks the mouse, and the value comes later.

### MS900 DPI (MS900.dll + Dongle.dll interface)

- Gate (vtable +0x168, 0x180015F30): paired type == 2 and `capability & 0x02`.
- Read (+0x1C0, 0x1800162B0): getDeviceSetting(idx, 0x8D). Words at reply +5 dpi, +7 min, +9 max, +11 step; MS900 logs
  "[RF] Initialized dpiData = (dpi,min,max,delta)". The MS900 plugin has no DPI constants: the range is the mouse's.
- Write (MS900 0x18000A0A0 → +0x178, 0x180015FF0): gen ≥ 3 → setDeviceSetting(idx, 0x0D, [lo, hi]) =
  `08 13 idx 0D 02 lo hi`; gen < 3 → cmd 0x11 (not used by Wispmouse).

### Input reports (report 0x01, handler 0x180008420; Wispmouse reads it only while a button is taken)

`01 08 idx level status` battery, `01 0A idx level` DPI level, `01 0B idx apiVer type seq status` setting confirmed,
`01 0C idx apiVer type data…` setting changed on the mouse, 1/3/4 pairing, 6 working status, 7 mouse/kb event,
9 host name, 0x0D dynamic key, 0x26 FW update completed.

## Bluetooth (MS900 direct, 413C:211B) — documented only

Bluetooth.dll: feature report 0x12, 16 bytes, `12 cmd data(≤14)` (builder 0x180007260), reply valid when
`[0]==0x12 && [1]==cmd`. Battery is cmd 0x0E (0x1800049F0): [2] level (same clamp), [3] charging. Other commands
(0x0D, 0x10, 0x7A, 0x7B, 0x7D, 0x14–0x18, 0x31–0x36) are not mapped. Not implemented: `hid::find_*` matches
`vid_xxxx` / `pid_xxxx` in the path, while Windows names BLE HID collections `…vid&02413c_pid&211b…`.

## What Wispmouse sends (whitelist in `allowed()`)

```
08 01                 version
08 0C                 extended capability (generation)
08 03 idx             paired device info, idx 1..6
08 10 idx             battery
08 14 idx 8D          DPI read            (MS900 only)
08 13 idx 8D 00       ask mouse for DPI   (MS900 only, when the receiver has none cached)
08 13 idx 0D 02 lo hi DPI write           (MS900 only, 1..32000, and inside the min/max/step read in the same apply)
08 FF 01 mask idx     button takeover     (mask only of 0x08 back / 0x10 forward; non-zero only by the MS900 model)
08 FF 01 00 idx       give buttons back   (both models and the guard process)
```

Everything else is refused before it reaches `set_feature`. DPI settings are offered only when the paired name is
"MS900", type 2, capability bit 0x02 and receiver generation ≥ 3 (DDPM's own conditions): the `dell-ms900` model
connects only then (`pick` / `ms900_ready`), so the window never shows DPI controls whose settings cannot load. Other
Dell mice on the same receiver, and an MS900 short of a condition, get battery only through `dell-receiver`; that model
re-checks every 30 s (on the worker's reads) and lets go of the receiver when an MS900 the other model can set appears
(e.g. the generation read failed once at connect). A model that finds nothing of its own on the receiver (say only a
Dell keyboard) does not scan it again for 30 s, instead of 8 SET/GET pairs per model every 3 s connect round.

A DPI write whose own reply is lost is still read back (up to 1.5 s): the SET may have reached the receiver, so State
shows what the mouse has; the write counts as done only when the read-back holds the value written.

## Not proven / open

- Which other Dell mice (MS3320W, MS5120W, MS7421W, MS5320W, …) use 2119 or their own receivers / BT PIDs: DDPM finds
  them by usage page, so their PIDs are not in the software.
- Meaning of the battery state byte (`chargingStatusAndState`); see "Charging" below.
- Paired info `[3]` / `[4]`: DDPM reads type at [3] and capability at [4], the real MS900 answers `01 02`. If DDPM is
  right, 02 is exactly its "DPI value" bit (its other bits: 04 host names, 10 battery, 20 known device, 40 Smart
  Pointer) but type 01 would not pass its own mouse check. Not resolved; the driver does not depend on it.

## Everything DDPM offers for the MS900 (audit 2026-12-16, DDPM 2.4.0.17)

| DDPM feature | Where it lives | Wispmouse |
|---|---|---|
| DPI value, range read from the mouse | mouse (setting 0x0D) | **done**, proven on the real mouse |
| Battery level | mouse (cmd 0x10) | **done** |
| Names of the paired PCs (cmd 0x0E) | mouse, display only | not read |
| Back / forward button actions | **PC** (DPMService), with a takeover command | not made, see below |
| Smart Pointer (button event bit 0x80) | **PC** overlay, needs capability bit 0x40 | not made |
| Pairing, unpairing, firmware update | receiver / mouse | forbidden |
| Report rate, DPI slots, DPI button, scroll inversion, backlight, macros, lighting, profiles, sleep, debounce | not offered for the MS900 | nothing to make |

Proof that the last row is complete: the MS900 plugin calls only these functions of the receiver interface (table at
0x180067858): +0x108..+0x128 and +0x1B0 (battery), +0x120 (button takeover), +0x140..+0x150 (host names), +0x168,
+0x178, +0x1C0 (DPI value), +0x180 (Smart Pointer check). The report-rate (+0x1A0, +0x208), DPI-slot (+0x1D8..+0x1F0) and
scroll-inversion (+0x1F8, +0x200) functions are called by the MS726 plugin, not by it. Their setting types exist in the
receiver code, so they must not be tried on an MS900: Dell never sends them to it. Names such as `reportRateChanged`
appear in every plugin because they share one Qt interface.

### Button actions are done on the PC

- Takeover (0x180006990, called from MS900 0x180009220): `08 FF 01 mask slot`, SET_FEATURE only, no reply is read. Mask =
  1 << (button - 1) for buttons 1..7, plus 0x80 for Smart Pointer. DDPM's default profile lists button 4 (Back) and
  5 (Forward), so 0x18 for both; 0x00 gives every button back.
- The mouse then reports those buttons as `01 07 slot 03 mask` and DPMService runs the action (MS900 0x180009600).
- Nothing about the action is stored in the mouse, and the takeover is sent again by the service. While it is active the
  button does nothing without a program on the PC that listens.
- The service's catalogue has 106 actions (some hidden): back / forward, volume, mute, play / pause, next, previous,
  cut, copy, paste, own keystroke, window maximise / minimise / close, zoom, show desktop, task view, switch app, search,
  lock, screen snip, notification / action centre, calculator, open file / folder / web page, new browser tab, sleep,
  shut down, sign out, voice typing, Copilot, sound output, DPI toggle, auto scroll, none; and per-app sets for Word,
  Excel, PowerPoint and Outlook. DPI toggle is a PC action too.

### In Wispmouse (2026-12-20, `driver/dell/pc.rs`, verified: false)

The user asked for every DDPM feature, so the MS900 model has `buttons: true`, `buttons_on_pc: true`, remappable slots
3 / 4 (back / forward) only. Nothing is written to the mouse except the takeover:

- Choices are stored in `CONFIG_DIR/dell-ms900-buttons.json` (a file with an unknown action loads as stock).
- A button whose choice is not its stock action is taken (`mask_of`); when both are stock nothing is sent and no marker
  is left. The mask is sent on connect, after a change, and again (at most every 10 s) when the mouse's working status
  `01 06 idx v` turns non-zero again, only while a button is taken.
- A listener thread reads input report 1 on the receiver's MI_02 / 0xFF00 collection (where `01 06`, `01 0B`, `01 0C`
  were seen on the user's receiver) and runs the action with `SendInput` (keys, clicks, media keys) or `LockWorkStation`.
  A release always matches its press; a stopping listener lets every key go. DPI +/- goes through the normal DPI write.
- Actions: the DDPM catalogue entries that map to Wispmouse codes (clicks, keyboard shortcuts incl. Win key, media,
  DPI +/-, off, Lock as raw `C0 4C 00 00`). Left out: Smart Pointer, shut down / sleep / sign out, calculator, open file /
  folder / web page, zoom in / out (Ctrl+Alt+wheel), the Office sets.

Giving the buttons back:

| how Wispmouse ends | what gives the buttons back |
|---|---|
| driver lets go (official app opened, receiver gone, release) | `release()` sends `08 FF 01 00 idx` |
| normal exit, crash, killed | guard process `wispmouse.exe --dell-guard <pid> <marker>`, started before the first takeover |
| receiver unplugged | its state goes with the power; on reconnect the saved choice is sent again |
| Wispmouse **and** its guard killed (e.g. `taskkill /im wispmouse.exe`) | **not given back until Wispmouse starts again**: the marker is still there, and the next connect gives back or takes again |

The guard: no window, tray, single-instance or prefs (it returns from `main` first, `guard_main`). It waits only while the
pid still runs `wispmouse.exe` (a reused pid counts as ended), acts only on the marker file `dell-ms900-takeover` in `%APPDATA%\com.wispmouse` (the app's CONFIG_DIR) that
still names that pid (`slot pid`, written before the takeover is sent), sends only `08 FF 01 00 slot` through
`allowed()`, tries 10 times 1 s apart (receiver absent or mouse asleep) and exits.

Remaining risk: the last row of the table, and the takeover's behaviour on the real mouse (accepted at all, kept through
sleep / power off) is not tested yet: the receiver was not plugged in.

Other Dell mice: MS355 (report rate), MS526 / MS726 / MS746 (report rate, 5 DPI slots; MS726 / MS746 also scroll
inversion) and MS526C (DPI slots) do have more on-mouse settings in their plugins. Not worked out: none is here to check
and whether they pair to 413C:2119 is not known.

## Hardware check (2026-12-15, user's MS900 on a Secure Link receiver 413C:2119)

Read-only, frames `08 01`, `08 0C`, `08 03 1..6` only:

```
08 01  -> 08 01 01 57 10 19 "Dell Secure Link Receiver" 01   ([0x1F] = 01: 0x0C exists)
08 0C  -> 08 0C 07 00 02 03 01 00..                          ([5] = 03: generation 3)
08 03 1 -> 08 03 01 01 02 EF 91 31 "MS900" 00 .. [0x1C] 61 00 37 00
08 03 2..6 -> 08 03 00 00..                                  (empty slots: no slot echo)
```

Correction to the static reading of 0x180005FF0: the device type (2 = mouse) is at **[4]**, not [3]; [3] is 01 on the
MS900 and is kept raw. The capability bit gate was dropped from `ms900_ready` because its byte is not proven; the MS900
model still needs name "MS900", type 2 and generation >= 3, and the DPI read must answer before anything is shown or
written.

Battery and DPI on the same MS900 (read-only, `08 10 01` and `08 14 01 8D`):

```
08 10 01    -> 08 10 01 3C 78 01 00 00 00 F4 01 00..          battery 60 %
08 14 01 8D -> 08 14 01 01 8D 40 06 20 03 40 1F C8 00 00..    DPI 1600, min 800, max 8000, step 200
```

Both match the parsers as written (the DPI reply echoes the type with the read flag, 0x8D). No write was sent.

DPI write test on the same MS900 (user approved; old value 1600 recorded and restored):

```
08 13 01 0D 02 08 07 (1800) -> 08 13 01 0D <seq> 00   accepted, [4] = sequence (53, DE, E6, ED ...)
08 14 01 8D                 -> still 1600 for 3 s after the write, also after 08 13 01 8D 00 (ask mouse)
next 08 13 (write or ask)   -> SET_FEATURE fails, Windows error 31, for about 4 s after a write; then accepted
```

No `01 0B` / `01 0C` input report arrived on MI_02 COL01 or MI_03 during the test. Not proven yet: whether the mouse
applies the 0x0D write (it may be asleep, so the receiver holds the setting), and when the cached 0x8D value follows.
The final restore `08 13 01 0D 02 40 06` was accepted on the 5th try (after ~4 s) and the read shows 1600.

Repeated while the user moved the mouse (awake), events on MI_02 COL01 (input report 1):

```
08 13 01 0D 02 08 07 -> 08 13 01 0D 2A 00
   01 0B 01 01 0D 2A 01                       mouse confirms type 0D, seq 2A, status 01 (~4 ms)
08 14 01 8D          -> still 1600            receiver cache does not follow a host write
08 13 01 8D 00       -> 08 13 01 8D AD 00     ask the mouse
   01 0B 01 01 8D AD 01
   01 0C 01 01 8D 08 07 20 03 40 1F C8        mouse reports dpi 1800 / min 800 / max 8000 / step 200 (~44 ms)
08 14 01 8D          -> 1800
```

Restore to 1600 behaved the same and was confirmed. **Proven:** the 0x0D write works on the MS900; the cached value only
updates after `08 13 slot 8D 00`. `apply_settings` therefore sends that ask right after the write and then polls the
read-back. While the mouse sleeps, the write is held by the receiver and further SETs fail with Windows error 31 for a
few seconds; the window then says to move the mouse and try again.

### Charging (user's MS900, 2026-12-15, read-only)

Two monitors (`dell_probe_charging`, 120 s and 90 s) while the user plugged and unplugged the USB-C cable:

- `08 10 01` stayed `08 10 01 <level> 7B 01 00 00 00 F4 01`: [4] = 0x7B with the cable in and out (an earlier read
  had 0x78), [5] = 01, [9..10] = 0x01F4. None of these changed with the cable.
- No new USB device appeared (only 413C:2119): the cable is charge-only for Wispmouse.
- No input report came at plug / unplug. Seen spontaneously: `01 06 01 00|01 01` (working status, toggles every few
  seconds), `01 0D 01 00/01 ..` then `01 0C .. 8D ..` and `01 08 01 <level> 7B ..` (the mouse re-reporting DPI and
  battery after waking), `01 08` alone when the level changes.
- The level rose 60 -> 63 % within a few minutes on the charger.

So the charging state is **guessed from the level** (`ChargeGuess`): +2 % above the lowest level seen = charging; a drop,
or no rise for 10 min below 100 %, = not charging; 100 % after a rise stays "charging" (full on the cable). A reading
without a level keeps the last known one.

## Audit 2026-12-15 (driver side)

- After a DPI write the mouse did not confirm (e.g. error 31, mouse asleep), the cached value is shown but the mouse is
  no longer marked responding and the error is kept: the cache proves nothing about the mouse.
- A DPI value found by the periodic / pre-change re-read that differs from the one shown is raised as a DPI-button
  event (stage 1), since the mouse's own DPI events arrive on a collection we do not open.
