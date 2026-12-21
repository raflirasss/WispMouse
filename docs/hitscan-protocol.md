# Hitscan protocol (driver `hitscan.rs`)

Driver: `app/src-tauri/src/driver/hitscan.rs`, two drivers for the two protocol generations Hitscan ships under
vendor id **0x3770** (no other brand uses it). Ported from OpenMouse; nothing here was tested on a Hitscan mouse by
Wispmouse, so both caps are `verified: false`.

| Driver | caps id | PIDs | Protocol |
|---|---|---|---|
| `Hitscan` | `hitscan` | 0x0100 cable, 0x0200 receiver, 0x0300 8K receiver | native *Hitscan Utility 1.0.2* (HIDUsb.dll) |
| `HitscanXvi` | `hitscan-xvi` | 0x0136 Hyperlight X (cable), 0x0194 Hyperlight N (cable), 0x0300 receiver | web app control.hitscan.com 1.0.15 |

## Telling the generations apart

0x0300 is listed by both drivers (`list_shared_usb_ids` shows `3770:0300 {"hitscan", "hitscan-xvi"}`). As in
OpenMouse (`isSupported` of both clients), each driver opens only a collection of its own shape:

- native: a collection with 17-byte input **and** output reports (report 8, 128-bit body);
- web: a collection with a 65-byte feature report (report 0, 64 bytes).

Then each sends one read-only identify before it claims the device: the native driver reads flash 0x00..0x05 (the reply
must echo command, address and length with a valid checksum), the web driver asks the firmware version (class 0, cmd
0x81; device id 0 on the receiver, 2 on a cable) and needs an `a1` reply with a non-zero version. `HitscanXvi` comes
first in `all()` (OpenMouse scores it 10, the native client 7).

**No `family()`**: OpenMouse captured no HID descriptor for any Hitscan device, so the usage page of either control
collection is unknown (the official DLL selects Windows interface 1 / collection 5, not a usage). Unlisted 0x3770
PIDs therefore do not connect yet. Once a descriptor is known, `(0x3770, page)` with the identify above is safe.

## Native protocol (Utility 1.0.2)

Transport: OUTPUT report 8 (WriteFile), answer on INPUT report 8 (not feature reports). 17-byte frames:

| byte | meaning |
|---|---|
| 0 | report id 8 |
| 1 | command |
| 2 | 0 |
| 3, 4 | flash address, big-endian |
| 5 | length (≤ 10) |
| 6..15 | data |
| 16 | `0x55 - sum(0..15)` |

Matching (HIDUsb.dll `UsbFinder_GetDeviceData`, server matcher 0x180011177): same command; a write (07) must come back
as a full 17-byte echo; a read (08) must echo address and length. 100 ms per try, three tries. Command 0A is an
unsolicited notification (bits not decoded): the driver then reads the head records again (DPI / polling button).

Commands sent: 08 read flash (only inside the 0xC0 image), 07 write flash (whitelisted records only), 04 battery
(`percent, charging, mV BE16` at data 0..3; a Hyperlight answers `3c 01 0f a3` on the cable), 12 firmware version
(BE16 at data 0..1, shown as `v1.02`).

Flash image (0xC0 bytes, CompX layout). Scalars are `[v, 0x55 - v]`; DPI records `[x, y, flags, 0x55 - x - y - flags]`.

| addr | setting | values |
|---|---|---|
| 0x00 | polling | 125/250/500/1000/2000/4000 Hz = 8/4/2/1/16/32 (8000 = 64 never written) |
| 0x02 | stage count | 1..4 |
| 0x04 | active stage | 0-based |
| 0x0A | lift-off | 1 = 1 mm, 2 = 2 mm |
| 0x0C + 4i | DPI stage i | PAW3395 encoder below |
| 0xA9 | debounce | 0..8 ms |
| 0xAB | motion sync | 0/1 |
| 0xAF | angle snapping | 0/1 |
| 0xB1 | ripple control | 0/1 |

DPI encoder (app 0x14000EC70, `DPIRange=50,4050,50,4100,26000,50,0x11`): up to 4050 code = dpi/50 − 1, flags 0; above
code = dpi/100 − 1, flags 0x11; bit 8 of the code adds 0x44 (26000 = `03 03 55`). Only canonical equal-axis records are
decoded. The app quantises 4150 to 4100; Wispmouse instead offers only exact values (`dpi_ranges` 50..4050/50,
4100..26000/100).

Writes: one record per frame; echo; the record is read back; on any failure every record written in this change is put
back as it was read (last first), except a polling record of 8000 Hz, which is never sent. Count / active stage are
written in the order that never leaves the active stage at or past the count.

## Web protocol (control.hitscan.com 1.0.15)

64-byte FEATURE report 0. Request `[0, 0, dev, len, class, cmd, data..]` (dev 2 = mouse, 0 = receiver, 1 for
GetDevicePID). Reply after dropping the report-id byte: `[a1, 0, 0, len, class, cmd, payload..]`; `02` = mouse asleep.
The vendor app waits 20 ms after the send, polls up to 30 times, retries the send up to 5 times; the driver does the
same. Payload byte 0 echoes the profile; settings live in the current onboard profile (`0x85` = current profile).

| class/cmd (get / set) | setting | encoding |
|---|---|---|
| 0/81 | firmware | 4 bytes `a.b.c.d` |
| 0/83 | battery | `[charging, percent]` |
| 0/8B (dev 1, data `2`) | paired mouse PID (receiver) | PID BE16 at payload 4..5 |
| 0/85 | current profile | 1..10 |
| 1/81 / 1/01 | DPI stages | `[count, xHi, xLo, yHi, yLo]×count`, 50..30000 step 50, get asks 6 slots, len byte 26 on set |
| 1/82 / 1/02 | active stage | 1-based |
| 1/80 / 1/00 | polling | 500/1000/2000/4000 = 2/1/32/64 (16 also reads as 1000; 8000 = 128 never written) |
| 1/88 / 1/08 | lift-off | 0.7 mm = 0x87, 1, 2 |
| 1/89 / 1/09 | motion sync | 0/1 |
| 1/94 / 1/14 | sensor angle | signed −30..30 |
| 1/8D | split X/Y DPI | read only: when on, a stage keeps the Y the mouse has |
| 0/87 / 0/07 | auto sleep | seconds BE16: 10, 30, 60, 300, 600; 0xFFFF never (0 / 0xFF00 read as never) |

Every write is followed by its get; a value that does not read back rolls back the fields already written in this change
(8000 Hz never). The active stage is polled every 5 s (input report 4 notifications are on a collection whose shape is
unknown).

## Caps

| | `hitscan` | `hitscan-xvi` |
|---|---|---|
| DPI | 50..26000 (50 / 100 above 4050) | 50..30000 / 50 |
| stages | 1..4, editable | 1..4, editable |
| polling | 125..4000 | 500..4000 |
| debounce | 0..8 ms | – |
| extras | lod (1, 2 mm), motion_sync, angle_snap, ripple | lod (0.7, 1, 2 mm), motion_sync, angle_tune −30..30, sleep |
| battery | yes (cable asked once; dropped if unanswered) | yes |
| buttons, macros, light, profiles, save_permanent | no | no |
| official app | `Hitscan Utility.exe` | – (web page) |

Unknown model: a mouse on the 0x0300 receiver whose GetDevicePID is not 0x0136/0x0194 gets `XVI_BASIC` (DPI, polling,
LOD only; `model_known() == false`). `refresh_model` asks again on the battery tick and reconnects once when the mouse
turns out to be a Hyperlight X/N. The native model records (MID 1, 2) are identical, so the native driver has no
basic variant.

`verified: false`: OpenMouse marks 0x0100 / 0x0200 `verified: true` in `HITSCAN_PRODUCTS` and quotes Hyperlight
battery replies, but its own protocol note says "Hardware tests are still required for all three transports and both
MIDs before any of this is marked verified", and no capture of a settings exchange is in the repo. Wispmouse keeps
both drivers unverified until a real mouse has been read and test-written.

## Left out, and why

- Buttons (native `0x60 + 4i` triples, web class 3): the named actions map to Wispmouse's button model only through
  a new `RAW_BUTTON` action table; left for later. Shortcut / macro triples would never be overwritten anyway.
- Macros, shortcuts, DPI stage colours, LED bar, dongle RGB (native 14/18, web class 2): no light model work yet.
- Native auto-sleep (0xB5/0xB7: units disagree between code and strings), sensor mode (0xB9), unnamed scalars.
- Web: performance/hyper mode, tracking mode, SPDT, scroll high-performance, click timings, split-DPI write, profile
  switch / rename / reset, macros.
- 8000 Hz on every path (and as a roll-back value), long range, pairing (05/06), VID/PID (0B), descriptor (0C),
  update / MTK mode (0D/11), factory reset (09), CID/MID read/write (01/F0/F1), driver status (02), profile switching
  (0E/0F), dongle ID (1A), slave firmware.
- `family()`: no usage page known (see above).

## Sources

OpenMouse mouse-protocol (AGPL-3.0) at commit `7f0c253`:

- `src/hitscan/index.ts`, `src/hitscan/settings.ts`, `src/hitscan/xvi.ts` (codecs)
- `src/drivers/hitscan/hid.ts`, `src/drivers/hitscan/xvi-hid.ts` (transport, matching, write/read-back flow)
- `src/hitscan/index.test.ts`, `settings.test.ts`, `status.test.ts`, `xvi.test.ts` (frame and DPI vectors, used in
  the Rust tests)
- `docs/hitscan-protocol.md`, `docs/hitscan-web-protocol.md`, `docs/hitscan/HID-{IDENTITY,COMMANDS,CONFIG,SETTINGS,BUTTONS}.md`

Captures: OpenMouse has no `captures/` entry for Hitscan; only the battery replies quoted in its codec comments.
