# Protokol Cooler Master (driver `coolermaster` dan `coolermaster_mm712`)

Dua protokol yang tidak berhubungan, dua file driver. VID `0x2516` (Cooler Master juga memakainya untuk keyboard; hanya
mouse yang dibuka). Belum ada satu byte pun dikirim ke mouse Cooler Master dari PC ini; test memakai mouse simulasi
(`Sim`). `verified: false` untuk semuanya.

## Sumber

OpenMouse `mouse-protocol` (AGPL-3.0) @7f0c253:
- `src/coolermaster/index.ts`, `src/drivers/coolermaster/hid.ts` (+ `hid.test.ts`, `index.test.ts`): protokol MM711.
- `src/coolermaster/mm712.ts`, `src/drivers/coolermaster/mm712-hid.ts` (+ `mm712-hid.test.ts`): protokol MM712.
- `captures/coolermaster-mm711/*` (handshake, get-dpi-level, get-performance, get-polling, get-debounce, set-polling).
- MM712 dibangun OpenMouse dari capture USB `github.com/syntactic-spice/coolermaster-usb-protocol` (tidak dibaca di sini,
  byte-nya ada di test OpenMouse).

Kedua file driver diawali baris `// Ported from OpenMouse mouse-protocol (AGPL-3.0) @7f0c253: ...`.

## ID USB

| VID:PID | Model | Driver (caps.id) | Collection |
|---|---|---|---|
| `2516:0101` | MM711 (kabel) | `coolermaster` | `0xFF00` / 1, report ID 0, 64 byte |
| `2516:0169` | MM712 kabel | `coolermaster-mm712` | `0xFF0A` / 1, 64 byte |
| `2516:01B7` | MM712 dongle 2.4 GHz | `coolermaster-mm712` | `0xFF0A` / 1, 32 byte (dua collection kembar) |

MM712 kabel-saja `2516:01DF` memakai protokol MM711, bukan MM712; tidak didaftarkan sebagai id (masuk lewat family).

## MM711 (`coolermaster.rs`)

- Handshake `41 80` (hanya untuk model yang dikenal), baca blok performa `52 40`, tulis `51 40`; polling baca `52 F0`,
  tulis `51 F0` (kode 1/2/4/8 = 1000/500/250/125 Hz).
- Blok performa: stage aktif [4], jumlah stage [5], 7 kode X [6..13] dan 7 kode Y [13..20] (DPI = (kode+1)*100), angle
  tuning [27] (-30..30), flag [28] (bit 0 angle snap, bit 1..2: 3 = LOD tinggi, 1 = rendah).
- Tulis = blok terakhir yang dibaca dengan hanya field yang berubah diganti; whitelist membandingkan byte lainnya.
- Tiap tulis dibaca balik; beda → blok lama ditulis kembali, apply gagal. Pengaturan baru bisa hilang saat mouse mati
  (`settings_volatile`), tidak ada perintah simpan yang terbukti.
- Capture MM711: semua frame baca dan `set-polling` cocok byte per byte dengan builder (test `frames_match_capture`, `capture_replies_parse`).


Caps: DPI 100..16000 /100, 1..7 stage (editable), polling 125/250/500/1000, extras LOD + angle snap + angle tuning,
tanpa baterai/tombol/lampu/macro. Family `(2516, 0xFF00)`: id tak terdaftar yang punya collection itu diidentifikasi
dengan satu baca `52 40`; hanya dipakai bila balasan cocok. Caps dasar: DPI 100..12000, polling, LOD; jumlah stage tetap.

## MM712 (`coolermaster_mm712.rs`)

- Request `CMD 81 SUB args`, balasan CMD+1. Status `46 81 00` (baterai, charging, kabel, profil, slot aktif), profil
  `44 81 02` baca / `44 81 01 p` ganti, debounce `5C 81 01` / `5C 81 02 ms` (1..6), blok setting 76 byte `4A` dibaca per
  halaman dan ditulis utuh (61 byte per halaman kabel, 19 lewat dongle).
- Blok: flag [0] (bit 0 angle snap, bit 1 LOD tinggi), slot aktif [1], polling [7], sleep [12..14], slot aktif [15],
  7 × (X, Y) DPI dari [16].
- Tulis hidup sampai mati atau ganti profil. Commit `54 81 01` hanya dari tombol "Simpan permanen di mouse".
- Caps: DPI 100..38000 /50, polling 125..1000, debounce 1..6 ms, baterai, 5 profil (ganti profil), `save_permanent`.
  Family `(2516, 0xFF0A)` dengan identifikasi lewat status `46 81 00` (baca saja); caps dasar tanpa stage/debounce/sleep/
  profil/commit.

## Tidak dikirim / ditinggal

- MM711: debounce (`52 10`/`51 10`: codec OpenMouse membaca byte 12, captureanya byte 13, sumber tidak cocok), lampu
  (`28`, `2B`, `A8`), tabel urutan DPI (`9B`), perintah simpan/firmware/reset.
- MM712: tombol (`48`), lampu (`4C`), macro, kode tombol sleep/power-off PC, firmware, pairing.
- `official_exe`: OpenMouse menyebut MasterPlus+ tapi bukan nama proses, jadi `None` (tidak ada deteksi app resmi).
