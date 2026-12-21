# Protokol Thermaltake (driver `thermaltake-iris`)

Label: **[TERBUKTI-HW]** = dicoba OpenMouse di mouse asli (Iris Optical RGB Hatsune Miku Edition, firmware byte
`0x80`, bcdDevice `0x6901`). **[TERBUKTI-KODE]** = ada di kode/test OpenMouse, belum dicoba di hardware.
**[DIKELUARKAN]** = tidak dipakai Wispmouse.

Belum ada satu byte pun dikirim ke mouse Thermaltake dari PC ini. Driver dibuat dari OpenMouse saja (statis) dan
diuji dengan mouse simulasi (`tests::Sim`) yang menjawab persis seperti fake device di test OpenMouse.

## Sumber

| # | Sumber | Isi |
|---|---|---|
| S1 | OpenMouse `mouse-protocol` (AGPL-3.0) @`7f0c253`: `src/thermaltake/index.ts` | frame, checksum, layout profil, tabel polling/DPI/debounce |
| S2 | @`7f0c253`: `src/drivers/thermaltake/hid.ts` | urutan baca/tulis, jeda, pilihan jalur config / short / none |
| S3 | @`7f0c253`: `src/thermaltake/index.test.ts`, `src/drivers/thermaltake/hid.test.ts` | byte vector dari mouse asli (kepala profil 0 dan 2, balasan `C4 08` / `DF 0D`), urutan frame yang diharapkan |
| S4 | @`7f0c253`: `docs/thermaltake-iris-testing.md` | interface Windows, apa yang sudah dicoba di hardware |
| S5 | @`7f0c253`: `src/drivers/registry.ts` baris 338–361 (`THERMALTAKE_CHANNEL_SCORE` = config 7, short 5, none 2) | urutan pilihan jalur |

OpenMouse sendiri mendekode protokol ini secara statis dari "Command Center Pro" (modul Iris, `HIDLib.dll`) dan app
"Iris" edisi Miku. `OpenMouse-Bridge` tidak dibaca. Tidak ada capture USB untuk Thermaltake di `captures/`.

## Mouse dan ID

| Model | VID:PID | Catatan |
|---|---|---|
| Tt eSPORTS Iris Optical RGB | `264A:1019` | product string "Iris Optical RGB" |
| Tt eSPORTS Iris Optical RGB Hatsune Miku Edition | `264A:1019` | mouse sama, cangkang beda; ID dan nama sama |

Kabel saja, tanpa baterai (`battery_none`).

## Interface (Windows, `HidP_GetCaps`) [TERBUKTI-HW S4]

| Interface | Collection | Report |
|---|---|---|
| 0 | Generic Desktop Mouse (`0x01/0x02`) | input 10, **feature 9 (tanpa report id, page 0xFF00 usage 0x80, 8 byte)** |
| 1 col01 | Keyboard | input 10, output 2 |
| 1 col02 | Consumer Control | input 3 |
| 1 col03 | **LED page `0x08`, usage `0x4B`** | input 28, **feature 2053** |
| 1 col04 | Generic Desktop Mouse | input 5 |

## Pilihan jalur (sama dengan registry OpenMouse) [S5]

`connect` membaca collection `264A:1019` (hanya descriptor, tidak mengirim apa pun) lalu memilih:

1. **Config** (skor 7): collection page `0x08` usage `0x4B` dengan feature length 2053. Semua fitur.
2. **Short** (skor 5): collection page `0x01` usage `0x02` dengan feature length 9 (interface 0). Hanya firmware,
   profil aktif, dan ganti profil (`CAPS_SHORT`: `settings: false`, 5 profil).
3. **None** (skor 2): tidak ada keduanya → terdeteksi saja (`CAPS_DETECT`), tidak ada yang dikirim.

Kalau membuka jalur config gagal, jalur short dicoba. Di Windows native col03 bisa dipakai langsung
(`HidD_SetFeature`/`IOCTL_HID_GET_FEATURE`), jadi jalur config yang normal dipakai; jalur short ada untuk kasus
collection itu tidak muncul. Ketiga varian caps memakai id `thermaltake-iris`.

## Frame

Report `0x0C` = perintah (2052 byte setelah report id, 8 byte pertama berarti, sisanya nol). Report `0x05` = satu
profil utuh. Di jalur short perintahnya sama, hanya 8 byte pertama, report id 0.

| Perintah | Byte | Balasan (index 0 = slot report id) | Status |
|---|---|---|---|
| baca firmware | `C4 08 00 00` | `B0 55 AA <fw>` (`fw` 0x80 → "V1.128") | TERBUKTI-HW (dua jalur) |
| baca profil aktif | `DF 0D 00 00 00` | `B0 C0 0D 00 00 5p` (5 profil di nibble atas, `p` aktif) | TERBUKTI-HW (dua jalur) |
| ganti profil | `DE 0D 00 00 5p`, lalu `C4 00` | baca lagi `DF 0D` | TERBUKTI-HW (dua jalur) |
| pilih profil untuk dibaca | `C4 0C p 00` lalu baca report 0x05 | `05 B0 p <checksum> <2048 byte> [pad]` | TERBUKTI-HW (5 profil) |
| buka jendela tulis flash | `C4 10 00 00 00` | – | TERBUKTI-HW |
| tulis profil | report 0x05: `00 p <checksum> <2048 byte> 00` | – | TERBUKTI-HW (polling) |
| tutup jendela tulis | `C4 00 00 00 00` | – | TERBUKTI-HW |

- Checksum: komplemen dua dari jumlah byte data, jadi data + checksum = 0 mod 256.
- Balasan `0x0C` dari Windows: status `B0` menimpa slot report id. Balasan dengan byte pertama selain `B0` ditolak
  (Wispmouse lebih ketat dari OpenMouse, yang juga menerima balasan Bridge tanpa status).
- Balasan jalur short: `00 B0 …` (9 byte, report id 0 di depan).
- Jeda (dari S2): firmware 100 ms, register 20, baca profil 150, buka tulis 100, tulis flash 400, tutup 20, ganti
  profil 300.

## Layout profil (offset di 2048 byte) [S1]

| Offset | Isi | Dipakai |
|---|---|---|
| 0 | polling: `08`=125, `04`=250, `02`=500, `01`=1000, `00`=2000 Hz (`10`=1500) | ya, tanpa 1500 |
| 2 | bit 7 = angle snapping (vendor menulis byte utuh `80` / `00`) | ya (`angle_snap`) |
| 4 | debounce = ms − 7 (1..25 → 8..32 ms) | ya |
| 8 | nibble atas = jumlah stage (1..4), nibble bawah = stage aktif | ya |
| 9..12 | DPI stage 1..4 dalam ratusan (1..50 → 100..5000) | ya |
| 48..137 | 18 slot tombol × 5 byte | DIKELUARKAN |
| 160..1898 | lampu | DIKELUARKAN |
| 2001.. | nama profil | DIKELUARKAN |

Jumlah stage di luar 1..4 dibaca sebagai 4 (seperti vendor). Byte level tidak ditulis ulang kalau stage tidak berubah
(ubah polling / debounce saja tidak menyentuhnya).

## Alur tulis (sama dengan `patchActiveProfile` OpenMouse) [TERBUKTI-HW S4]

1. `DF 0D` → profil aktif `p`; kalau beda dengan `State.profile`, tidak ada yang ditulis (`OTHER_PROFILE`).
2. `C4 0C p`, baca 0x05 → blok lama (status, index, checksum dicek).
3. Blok baru = blok lama dengan hanya byte milik setting yang berubah. Sama persis → tidak ada yang ditulis.
4. Blok lama disimpan ke `mouse-backup/thermaltake-iris-profil<n>-setting-<waktu>.json` (sekali per profil per
   koneksi).
5. `C4 10`, tulis 0x05, tunggu 400 ms, `C4 00` (selalu dikirim, juga kalau langkah sebelumnya gagal).
6. `C4 0C p`, baca lagi: harus sama byte per byte. Kalau tidak (dan bukan blok lama), blok lama ditulis kembali
   dengan alur yang sama, lalu Err.

Whitelist (`allowed`) dicek tepat sebelum setiap kirim: hanya 7 perintah di atas (profil < 5, register hanya `0x0D`,
sisa payload nol; `C4 0C`/`C4 10` hanya di jalur config), dan tulis 0x05 hanya kalau checksum benar dan setiap byte
yang beda dari blok yang baru dibaca ada di offset 0/2/4/8/9..12 dengan nilai yang sah.

## Caps

| | `CAPS` (config) | `CAPS_SHORT` | `CAPS_DETECT` |
|---|---|---|---|
| settings | DPI 100..5000 step 100, 1..4 stage (bisa diubah), polling 125/250/500/1000/2000, debounce 8..32 ms, `angle_snap` | – | – |
| profil onboard | 5 | 5 | – |
| tombol / macro / lampu / simpan permanen | tidak | tidak | tidak |
| verified | false | false | false |
| official app | "Iris", proses `IrisMain.exe` | sama | sama |

Setiap tulis profil langsung masuk flash (tidak volatile), jadi tidak perlu "simpan permanen".
Pengaturan dibaca ulang tiap 30 s di tick baterai (tombol DPI/profil di mouse mengubahnya tanpa memberi tahu).

## Family (mouse Thermaltake lain): tidak ada

`family()` kosong, karena:
- OpenMouse sendiri hanya mengklaim `264A:1019` (berdasarkan product id), tanpa deteksi family.
- Collection config ada di usage page LED `0x08`, bukan page vendor; VID `264A` juga dipakai produk Thermaltake lain
  (keyboard dll., software yang sama). Mengirim `DF 0D` ke perangkat yang belum dikenal tidak terbukti aman.
- Semua setting adalah tulis ulang satu blok flash 2048 byte yang layout-nya hanya terbukti untuk Iris; tidak ada
  subset "dasar" yang aman untuk model lain.

## Yang dikeluarkan dan alasannya

- **1500 Hz** (`0x10`): vendor menulisnya tapi membacanya kembali sebagai 1000 Hz (S4 "Not verified"). Kalau mouse
  sudah menyimpan `0x10`, nilainya dibiarkan (rate_idx 0).
- **2000 Hz** tetap ada: byte `00` terbaca tersimpan di hardware dan di-decode S1/S3, tapi report rate yang benar-benar
  terkirim belum diukur OpenMouse.
- **Lampu** (`160..1898`, `C4 16 E1 FF R G B`): S4 menyebut offset baca/tulis vendor tidak cocok untuk efek 5..8; butuh
  capture dulu.
- **Tombol** (18 slot) dan **macro** (`C4 0B`, report 0x04): didekode di S4 tapi tidak diimplementasi/diuji OpenMouse.
- **LOD, baterai**: tidak ada di protokol ini.
- **Register selain `0x0D`**, report 0x06, firmware: tidak pernah dikirim.
- **verified = false**: OpenMouse tidak punya flag `verified` untuk Thermaltake di kode; dokumen S4 mencatat tes
  hardware lewat Bridge, tapi driver Wispmouse ini belum pernah jalan di mouse asli.
- Nama proses "Command Center Pro" tidak disebut OpenMouse, jadi hanya `IrisMain.exe` yang dicek.
