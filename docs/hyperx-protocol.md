# Protokol HyperX (driver `hyperx` dan `hyperx_universal`)

Dua protokol, dua file driver, tidak pernah berbagi USB id:

- **Lama ("NGenuity2")**, `app/src-tauri/src/driver/hyperx.rs`: Pulsefire Haste (generasi pertama).
- **NGENUITY 3.x ("universal")**, `app/src-tauri/src/driver/hyperx_universal.rs`: Pulsefire Haste 2 S dan
  Pulsefire Haste 2 Wireless.

Label: **[OM-HW]** = OpenMouse menguji di mouse asli (round-trip tulis + baca balik). **[OM]** = ada di kode dan test
OpenMouse, tanpa uji hardware. Belum ada satu byte pun dikirim ke mouse HyperX dari PC ini; semua test Wispmouse memakai
mouse simulasi (`Sim`). Hanya mouse; headset dan keyboard HyperX tidak disentuh.

## Sumber

| # | Sumber | Isi |
|---|---|---|
| S1 | OpenMouse `mouse-protocol` (AGPL-3.0) @7f0c253: `src/hyperx/index.ts` | codec protokol lama: opcode, layout balasan, frame tulis |
| S2 | OpenMouse @7f0c253: `src/drivers/hyperx/hid.ts` + `hid.test.ts` | driver WebHID protokol lama, `isSupported`, vektor byte test |
| S3 | OpenMouse @7f0c253: `src/hyperx/universal.ts` | codec NGENUITY 3.x: katalog produk (`verified: true`), command, layout |
| S4 | OpenMouse @7f0c253: `src/drivers/hyperx/universal-hid.ts` + `universal-hid.test.ts` | driver WebHID, ACK, urutan tulis + konfirmasi, vektor byte (termasuk paket asli Haste 2 S) |
| S5 | OpenMouse @7f0c253: `docs/hyperx-pulsefire-haste-2-s.md` | catatan verifikasi hardware Haste 2 S / Haste 2 Wireless |
| S6 | OpenMouse @7f0c253: `src/drivers/registry.ts` baris 306–310 | dua client dipisah lewat usage page / report ID |

Lisensi:
- Kedua file driver memakai header `// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: ...`.
- S3/S5 menyebut protokol universal "cross-referenced with `PMarinov1994/ngenuity-linux-cli` (`universal.md`)". OpenMouse
  menyimpan lisensinya di `docs/hyperx-ngenuity-linux-cli.LICENSE`: **MIT, Copyright (c) 2026 Plamen Marinov**. Wispmouse
  tidak menyalin kode dari proyek itu (yang di-port adalah TypeScript OpenMouse), tapi layout protokolnya berasal dari
  sana lewat OpenMouse. Kalau kelak dianggap "substantial portion", syarat MIT cukup: sertakan baris copyright + teks
  lisensi MIT itu.
- S1 menyebut protokol lama hasil reverse engineering `evan-razzaque/open-pulsefire-haste` (diadaptasi dari
  `santeri3700/hyperx_pulsefire_dart_reverse_engineering`). Lisensi kedua proyek itu tidak ada di clone OpenMouse; tidak
  ada kode mereka yang dibaca atau disalin di sini.
- `OpenMouse-Bridge` tidak dibaca.

Capture: folder `captures/` OpenMouse tidak punya capture HyperX. Bukti byte = vektor test S2/S4 (S4 memuat paket baterai
asli Haste 2 S `51 02 2f 00 1c 00 e8 0e 01 01 0a`).

## ID USB

| VID:PID | Model | Jalur | Driver / caps |
|---|---|---|---|
| `0951:1727` | Pulsefire Haste (era Kingston) | kabel | `hyperx-haste` |
| `03F0:0F8F` | Pulsefire Haste (era HP) | kabel | `hyperx-haste` |
| `03F0:048E` | Pulsefire Haste, "wired-mode alt" (era HP) | kabel | `hyperx-haste` |
| `03F0:028E` | Pulsefire Haste dongle (era HP) | 2.4 GHz | `hyperx-haste` |
| `03F0:0AB8` | Pulsefire Haste 2 S | kabel USB-C | `hyperx-haste2s` |
| `03F0:0BB8` | Pulsefire Haste 2 S | dongle 2.4 GHz | `hyperx-haste2s` |
| `03F0:0D97` | Pulsefire Haste 2 Wireless | kabel USB-C | `hyperx-haste2-wireless` |
| `03F0:0F98` | Pulsefire Haste 2 Wireless | dongle 2.4 GHz | `hyperx-haste2-wireless` |

## Protokol lama (`hyperx.rs`) [OM]

Transport: collection vendor usage page `0xFF00`, usage `0x01`, report ID 0, satu output dan satu input report 64 byte
(Windows: panjang 65 dengan byte report ID). Tidak ada feature report. Driver hanya membuka collection dengan output
report 65 byte (itu yang membedakannya dari Haste 2 Wireless yang juga di `0xFF00 / 0x01`, tapi report-nya bernomor, 64).

| Command | Frame (byte 0.., sisanya nol sampai 64) | Balasan (setelah byte report ID 0) |
|---|---|---|
| koneksi | `46` | `[0]=46`, `[3]` 1 = wireless, 2 = kabel |
| info hardware | `50` | `[0]=50`, `[3]=3C`, `[4..6]` PID LE, `[6..8]` VID LE, `[8..12]` BCD build/rev/minor/major, `[20..]` nama |
| baterai | `51` | `[0]=51`, `[4]` persen (0 / >100 = tidak ada), `[5]` 1 = mengisi, 2 = penuh |
| DPI | `53` | `[0]=53`, `[4]` slot aktif, `[5]` mask slot aktif, `[8]` maks (DPI/100, `A0` = 16000), `[12..22]` 5 × u16 LE DPI/100, `[37]` lift-off 1 / 2 mm |
| pilih slot aktif | `D3 00 00 01 slot` | tidak ada |
| mask slot | `D3 01 00 01 mask` | tidak ada |
| DPI satu slot | `D3 02 slot 02 lo hi` (DPI/100) | tidak ada |
| lift-off | `D3 05 00 01 mm mm` (1 atau 2) | tidak ada |
| simpan DPI | `DE 03` | tidak ada |

- Vektor test S2 yang dicek di `frames_match_openmouse` / `parsers_match_openmouse`: `D3 02 00 02 10 00` (1600),
  `D3 00 00 01 03`, `D3 01 00 01 07`, `D3 05 00 01 02 02`, `DE 03`; info `8E 04 F0 03 09 00 01 04` → `03F0:048E`
  4.1.0.9; baterai 85 % mengisi; koneksi 1/2.
- DPI 200..16000 kelipatan 100, 5 slot. Stage Wispmouse = slot yang aktif di mask, urut naik. Jumlah stage tetap →
  layout slot dipertahankan (mask jarang seperti `0b00101` tetap); jumlah berubah → slot 0..n-1 (sama dengan aturan
  encoder universal OpenMouse).
- Urutan tulis: nilai DPI yang berubah → pilih slot aktif (sebelum mask kalau slot itu sudah aktif, sesudahnya kalau
  belum) → mask → lift-off → `DE 03` → baca `53` sampai cocok (5×, jeda 60 ms, `WRITE_CONFIRM_ATTEMPTS` /
  `WRITE_SETTLE_MS` OpenMouse). Tidak cocok → frame yang mengembalikan nilai lama + `DE 03`, baca lagi, Err.
- `DE 03` ikut dikirim karena itulah urutan tulis OpenMouse (`setDpi`, `setLiftOffDistance`). Akibatnya perubahan
  tersimpan di mouse (bukan volatile). `DE FF` (simpan semua) tidak pernah dikirim.
- Catatan: `setDpi` OpenMouse menulis slot 0 = X dan slot 1 = Y; itu salah tafsir di driver mereka (codec dan
  decoder sama-sama menyebut "profile" = slot DPI). Wispmouse memakai arti codec: `D3 02 slot` = DPI slot itu, dan
  selalu dibaca balik lewat `53`.
- Pilih slot (`D3 00`) dan mask (`D3 01`) hanya ada di codec + test S1/S2, tidak dipakai driver OpenMouse. Dipakai
  karena dibaca balik di `53`; mismatch = rollback.
- Baterai hanya dibaca saat `46` bilang wireless (seperti `readStatus` OpenMouse). Haste kabel `1727` / `0F8F`:
  `battery_none`.

## Protokol NGENUITY 3.x (`hyperx_universal.rs`) [OM-HW]

Transport: report bernomor, 63 byte data (64 dengan report ID). Request = report `cmd`, data `sub, payload`. Balasan
= report `cmd + 1`, data `sub, ...`. ACK = report `FF`, data `01, 12 byte device id, cmd (atau cmd+1), sub, status`
(0 = diterima, 1 = ditolak). Haste 2 S: usage page `0xFF90` / usage `0xFF00`. Haste 2 Wireless: `0xFF00` / `0x0001`.
Driver hanya membuka collection dengan output report 64 byte.

Baca selalu slot 0 (live). Tulis selalu slot 1 (`01 00`): di Haste 2 S itu mengubah live **dan** flash sekaligus;
tulis ke slot 0 di-ACK tapi diabaikan firmware [S5]. Jadi setiap perubahan tersimpan permanen; tidak ada perintah
"save" terpisah (`save_permanent` = false, `settings_volatile` = false).

| Command | Frame | Balasan (data setelah report ID) |
|---|---|---|
| info | `10 01` | report `11`: `[0]=01`, `[34..36]` VID, `[36] [38] [40] [44]` PID terkait (`[40]` receiver, `[44]` mouse kabel), `[42..44]` / `[46..48]` firmware BCD |
| koneksi | `52 01` | report `53`: `[1]` 1 = bangun, 0 = tidur (hanya lewat dongle) |
| baterai | `50 02` | report `51`: `[1]` persen, `[2]` 0 / 1 mengisi / 2 penuh |
| baca tabel DPI | `32 02 00` | report `33`: `[1]` kode polling, `[2]` mask, `[3]` slot aktif, `[4+5i]` u16 LE kode DPI, R, G, B |
| tulis tabel DPI | `32 01 01 00` + 28 byte (urutan sama dengan baca) | ACK |
| baca sensor | `36 02 00` | report `37`: `[1]` angle snap, `[2]` angle tune i8, `[3]` angle tune on, `[4]` lift-off (0 = 1 mm, 2 = 2 mm), `[5]` motion sync |
| tulis sensor | `36 01 01 00` + 5 byte | ACK |

- DPI = (kode + 1) × 50, 50..26000 [OM-HW, 30000 ditolak status 1]. Polling `40/20/10/08` = 125/250/500/1000 Hz;
  `04/02/01` (2000/4000/8000) ditolak firmware dan tidak pernah dikirim (whitelist). Lift-off hanya `00` / `02`
  (`01`, `03` ditolak). Angle tune −30..+30. Motion sync hanya Haste 2 S (Haste 2 Wireless membacanya 0).
- Tabel ditulis utuh: polling, mask, slot aktif dan nilai stage dari permintaan; warna stage dan slot yang tidak dipakai
  ditulis kembali persis seperti dibaca. Sensor juga: hanya field yang diubah.
- ACK status ≠ 0 → Err. Tidak ada ACK (Haste 2 Wireless lewat kabel tidak mengirimnya [S5]) → read-back yang memutuskan.
- Baca balik sampai cocok (4×, jeda 30 ms). Tidak cocok → blok lama (tabel dan/atau sensor) ditulis lagi, Err.
- Vektor test S4 yang dicek di `codecs_match_openmouse`: tabel `08 0F 02 | 07 00 FF 00 00 | ...` → 1000 Hz, 4 stage
  400/800/1600/3200 aktif stage 3, slot 5 = 6400 dipertahankan, encode ulang `32 01 01 00 08 0F 02 ...`; sensor
  `36 01 01 00 01 F6 01 02 01` (snap, −10°, 2 mm, motion sync); ACK cocok untuk `32` dan `33`; info Haste 2 S
  (`0DB8 0CB8 0BB8 0AB8`, receiver 4.1.0.1, mouse 1.1.0.1); paket baterai asli → 47 %.
- Dongle + mouse tidur: `52 01` = 0 → State "Mouse sedang tidur", tidak ada yang dibaca/ditulis. Report spontan
  `FB 0A xx` (tidur/bangun) hanya memicu baca ulang setting.

## Family (mouse baru yang id-nya tidak ada di daftar)

| Driver | (VID, usage page) | Syarat sebelum kirim apa pun (descriptor saja) | Identify (baca saja) |
|---|---|---|---|
| `hyperx-legacy` | `(0x0951, 0xFF00)` | usage `0x01`, input + output report 65 byte, dan device yang sama punya collection mouse (page 1, usage 2) | `50`: balasan echo `50` dengan VID/PID = device yang dibuka, lalu `53` harus terbaca valid |
| `hyperx-ngenuity` | `(0x03F0, 0xFF90)` | usage `0xFF00`, input + output report 64 byte, dan collection mouse | `10 01`: balasan report `11` sub `01`, VID `03F0`, PID device ada di daftar PID-nya |

- Ketat sesuai brief: VID HP `03F0` dipakai banyak perangkat HP, dan page `0xFF00` dipakai di mana-mana. Jadi family
  lama **hanya** VID Kingston; family universal **hanya** page `0xFF90`. Haste lama di VID HP dan model baru universal di
  `0xFF00` (seperti Haste 2 Wireless) hanya lewat daftar id. OpenMouse sendiri lebih longgar (lama: semua `0951`/`03F0`
  di `0xFF00/01` yang bukan universal).
- Tidak cocok → device dilepas, `Connect::Absent`, tidak ada yang ditulis.
- Model belum dikenal: caps dasar, `verified: false`, tanpa tombol/macro/lampu/profil/simpan permanen.
  - Lama: DPI 200..16000 kelipatan 100 dibatasi maksimum yang dilaporkan mouse (`53` byte 8), stage 1..5, lift-off.
  - Universal: DPI 50..26000 kelipatan 50, polling 125..1000, stage 1..5, lift-off (sama di semua model yang dikenal).
- Pemisahan lama ↔ universal (seperti registry OpenMouse baris 306–310): id dikenal tidak beririsan; family beda
  (VID, page); panjang report (65 vs 64) dicek sebelum membuka.

## Caps

| caps id | Model | verified | DPI | Polling | Stage | Extra | Baterai |
|---|---|---|---|---|---|---|---|
| `hyperx-haste` | Pulsefire Haste | false | 200..16000 /100 | — (tidak bisa dibaca) | 1..5 | lod (1 / 2 mm) | ya (wireless) |
| `hyperx-legacy` | model lama belum dikenal | false | 200..16000 /100 (≤ maks mouse) | — | 1..5 | lod | ya (wireless) |
| `hyperx-haste2s` | Pulsefire Haste 2 S | true | 50..26000 /50 | 125/250/500/1000 | 1..5 | lod, angle_snap, angle_tune, motion_sync | ya |
| `hyperx-haste2-wireless` | Pulsefire Haste 2 Wireless | true | 50..26000 /50 | 125/250/500/1000 | 1..5 | lod, angle_snap, angle_tune | ya |
| `hyperx-ngenuity` | model universal belum dikenal | false | 50..26000 /50 | 125/250/500/1000 | 1..5 | lod | ya |

`verified: true` untuk Haste 2 S / Haste 2 Wireless karena OpenMouse menandainya `verified: true` dan menguji
round-trip DPI/polling/sensor di hardware [S5]; transport Windows Wispmouse sendiri belum diuji di mouse itu.
Official app: "HyperX NGENUITY"; OpenMouse tidak menyebut nama prosesnya, jadi `official_exe` = None.

## Yang sengaja tidak dikirim / tidak dibuat

- **Polling protokol lama** (`D0 00 00 01 kode`): ada di S1/S2, tapi tidak ada perintah baca polling (OpenMouse
  menampilkan 1000 Hz tetap). Tidak bisa dibaca balik → tidak ditulis.
- **Tombol**: lama `54`/`D4` (layout tidak ada di S1); universal `20 01..05`: setiap tulis diawali `20 05` key reset slot
  1 (+ reset MCU), lalu header + halaman. Rollback berarti reset lagi; ditunda.
- **Lampu**: lama `52`/`D2` (layout tidak didokumentasikan); universal `40 xx` brightness dan `42 xx` preset (terbukti S5,
  tapi efeknya lampu roda, sedangkan model lampu Wispmouse = lampu stage DPI; `40 01` di Haste 2 Wireless tanpa ACK).
  Warna stage di tabel DPI tetap ditulis kembali seperti dibaca, tidak bisa diubah dari Wispmouse.
- **Peringatan baterai lemah** `50 01` (5–25 %, ikut menyimpan): Wispmouse punya peringatan baterai sendiri.
- **Simpan semua** `DE FF`, firmware/DFU, pairing, reset pabrik, dan semua opcode lain: tidak ada di whitelist.
- **Polling ≥ 2000 Hz** universal: kode `04/02/01` ditolak whitelist (dan firmware).

## Test (`cargo test hyperx`)

`hyperx.rs`: frame vs vektor S2, parser, whitelist menolak frame terlarang (dan tidak mengirimnya), rencana tulis hanya
yang berubah (stage, mask, slot aktif, lift-off), mask jarang, rollback saat read-back beda, baterai hanya wireless,
identify family terima/tolak. `hyperx_universal.rs`: codec vs vektor S4, whitelist, tulis satu blok + read-back,
rollback (blok diabaikan) dan ACK ditolak, identify family, id/family lama dan universal tidak beririsan.
