# Glorious

> Ported from OpenMouse (AGPL-3.0) @f9aa90b. The facts below come from that code, its docs, tests and captures; nothing here was measured on hardware by Wispmouse. Every caps entry is `verified: false`.

## What Wispmouse does with it

| Driver (`driver/`) | Caps id | Mice and USB ids | What works |
|---|---|---|---|
| `glorious_model_i.rs` | `glorious-model-i` | Model I, original wired: `22D4:1503` | DPI stages and colours, polling, debounce, lift-off, lighting, 3 profiles |
| `glorious_sinowealth.rs` | `glorious-sinowealth` | Model O / O-: `258A:0036`; Model D / D-: `258A:0033`; Model O Eternal: `3794:A000` | DPI, active stage, polling, debounce, lighting |
| `glorious_classic.rs` | `glorious-classic` | wireless "classic" line, see below | detected; battery; firmware on one model |
| `glorious_core2.rs` | `glorious-core2` | Model O 2 PRO and D 2 PRO 4K/8K: `258A:201B / 201C` cable, `2035 / 2036` receiver | detected; battery and firmware |
| `glorious_o2.rs` | `glorious-o2` | Model O 2 / D 2 / I 2 (Pixart), VID `093A` | detected only |

The rule behind "detected only": Wispmouse changes a setting only when it can read the mouse back and put the old value back. The classic, core2 and O 2 protocols have no setting reads, so nothing is written to them, even though OpenMouse writes them (it shows the values it last wrote itself).

Never sent to any Glorious mouse: firmware update, bootloader entry or exit, pairing, factory reset, VID/PID or RF id changes, 2000/4000/8000 Hz polling, buttons, macros. The bootloader ids `258A:2103` and `258A:2113` are claimed by no driver.

## Model I (22D4:1503)

Interface 1, usage page `0xFF01` usage 2. Feature reports `A1` (64 bytes with the id: commands and short answers) and `A0` (1041 bytes: profile answers and the performance write). Every SET is followed by a GET; byte [1] is the status (1 done, 3 or 4 busy: read again, never resend). Answers carry `0xA0` at [0].

| Frame | Meaning |
|---|---|
| `A1 0B 03` | active profile |
| `A1 0B 07 p` | read profile p (1..3) |
| `A1 0B 04 p` | select profile p |
| `A0 0D 1F p` | performance write: polling, debounce, lift-off, stage count, active stage, six X/Y pairs, six colours |
| `A1 0C p` | lighting write |

Profile offsets (answer, id at [0]): profile 16, rate 17 (8/4/2/1 = 125/250/500/1000), debounce 18, angle snapping 19 (carried over), lift-off 20 (0 = 1 mm, 1 = 2 mm), stage count 21, active 22, DPI 23.., colours 48.., lighting 147..191. DPI 100..19000 step 50, debounce even 0..16.

A write is read back and compared byte for byte; bytes 69 and 191 change on their own. OpenMouse saw about one write in thirty leave a blank profile until sent again, so a write is retried up to 3 times, and one that still reads back wrong is rolled back. The one-setting commands `A1 0D 01..04` are acknowledged but not stored on hardware and are not used.

## Model O / D / O Eternal (SinoWealth)

Vendor usage page `0xFF00`. Feature report 5 is a 6-byte command (`05 cmd arg 00 00 00`), answered on report 5 or, for the settings block, on report 4 (6 on "long" firmware).

| Command | Meaning |
|---|---|
| `05 11` | the profile 1 settings block follows on report 4 / 6 |
| `05 1A 00` | read debounce: `05 1A n`, n * 2 ms |
| `05 1A n` | write debounce, n = 2..8 (4..16 ms) |

Block (id at [0], 123..167 bytes):

| Offset | Meaning |
|---|---|
| 0x01 | command echo `0x11` |
| 0x03 | in a write: block size - 8 |
| 0x09 | sensor: `06` PMW3360 (12000), `08` PMW3212 (7200), `0E` PMW3327 (10200), `0F` PMW3389 (16000) |
| 0x0A | low nibble polling code 1..4 = 125/250/500/1000 Hz; bit 7 = X and Y stored apart |
| 0x0B | low nibble stage count, high nibble active stage (1-based among the enabled) |
| 0x0C | one bit per disabled stage slot |
| 0x0D | 8 DPI slots, 1 byte (2 with separate X/Y). DPI = (byte + 1) * 100 on PMW3360 / 3327, byte * 100 on the others |
| 0x35 | effect: 0 off, 1 Glorious (rainbow), 2 static, 5 breathing random, 9 wave, 0x0A breathing one colour, 0xFF no LEDs |
| 0x36 / 0x38 / 0x54 / 0x7C / 0x7D | per effect: high nibble brightness 1..4, low nibble speed 1..3 |
| 0x39 / 0x7E | static / breathing colour, stored red, blue, green |

The write is the block as read with the requested bytes changed, on the report that answered, zero padded. Wispmouse waits 300 ms (reading sooner returns zeros from 0x2C on), reads it back, compares everything from offset 9 and writes the old block back on a difference. The original block is saved to `mouse-backup` before the first change. The settings stay on the mouse, so there is no separate permanent save.

Limits:

- Writes are refused when the answer is padded past 167 bytes: its true size, which goes into the header, is then unknown. Whether Windows returns the block at its own length is not tested.
- An unknown sensor byte makes the mouse read only.
- Debounce is offered only when its answer can be read.
- Only profile 1 is read and written. A mouse running profile 2 or 3 would store a change and show no difference.
- The stage count and which slots are enabled cannot be changed.
- `258A:0027` (older Model O firmware) is shared with many other brands' mice and is not claimed.

## Classic line (detected only)

| Ids (cable / receiver) | Model |
|---|---|
| `258A:2011 / 2022` | Model O Wireless |
| `258A:2012 / 2023` | Model D Wireless |
| `258A:2013 / 2024` | Model O- Wireless |
| `258A:2014 / 2025` | Model D- Wireless |
| `258A:2019 / 2033` | Model O 2 PRO |
| `258A:201D / 2039` | Series 2 PRO |
| `258A:2015 / 2027` | Model O Pro |
| `258A:2018 / 2031` | Series One Pro |
| `258A:201A / 2034` | Model D 2 PRO |
| `320F:823A`, `821A`, `831A`, `827A` | Model O V2, I 2 Wireless, I 2, O 2 Mini |
| `3794:A312 / A300` | Model O3 Wireless |

Unnumbered 64-byte feature report on usage page `0xFFFF`, `0xFF01` or `0xFF00`, framed as in core2 below. Sent: battery, and firmware (`[2]=00 [3]=06 [5]=81`) on `258A:2018` only, the one unit it was verified on. The `320F` units declare a 263-byte report whose layout is unknown; nothing is sent to them.

OpenMouse writes DPI, polling, lift-off, debounce and light on this line without any way to read them, and lists commands that must never be sent from here: bootloader entry (register 0, data `B0`), bootloader exit, the RF id rewrite (`0A`), and `82`, whose "get brightness" form writes.

## Core2: O 2 PRO / D 2 PRO 4K/8K (detected only)

Usage page `0xFFFF`, the collection with the unnumbered 64-byte feature report (`258A:201B / 201C / 2035 / 2036`). Request body: [2] target (`02` mouse, `00` receiver), [3] length, [4] bank, [5] register, data from [6]. Answer after 60 ms: [0] status (`A1` ok, `A0` busy, `A2` failed, `A4` mouse not found), [5] register, data from [6].

| Read | Request | Answer data |
|---|---|---|
| battery | `00 00 02 02 00 83` | charging flag, percent (0 shows as 1) |
| firmware | `00 00 02 03 00 81` (target `00` through the receiver) | version a.b.c.d, wired product id |

CORE issues no other read. Stages, colours, polling, lift-off, debounce, motion sync and the profile are write only, so none of them is sent.

## O 2 / D 2 / I 2 (detected only, no traffic)

VID `093A`, usage page `0xFF00`, feature report 3. Ids: `822A / 822D / 822B` (O 2: cable, receiver, Bluetooth), `825A` (D 2 wired), `824A / 824D / 824B` (D 2 Wireless), `826A / 826D / 826B` (O 2 Mini Wireless), `827A` (O 2 Mini), `832A` (D- 2), `821D / 821B` (I 2 Wireless). Settings go out as four fragments that carry every value at once (lighting as three more) and are never echoed, so changing one value would overwrite the others with guesses.

## Sources (OpenMouse, AGPL-3.0, commit f9aa90b)

`src/glorious/index.ts`, `src/glorious-classic/index.ts`, `src/glorious-core2/index.ts`, `src/glorious-model-i/index.ts`, `src/glorious-sinowealth/index.ts`, `src/drivers/glorious/{hid,classic-hid,core2-hid,model-i-hid,sinowealth-hid}.ts` and their tests, `src/drivers/vendors.ts`, `docs/glorious-model-i.md`, `docs/glorious-o2-pro-4k8k.md`, `docs/glorious-series-one-pro.md`, `captures/glorious-model-i-wired/`, `captures/glorious-o2-pro-4k8k-wired/`.
